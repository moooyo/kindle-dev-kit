//! Zero-external-dependency interactive HTTP desktop previewer wrapping
//! [`EinkRuntime`] + [`HeadlessBackend`].
//!
//! Serves an inline HTML5 canvas viewer at `http://127.0.0.1:<port>/` showing
//! the live grayscale framebuffer, an EPDC waveform heatmap toggle, KSC/KPW6
//! device switcher, portrait/landscape rotation, dark-mode toggle, and direct
//! pointer click/drag/swipe translation into [`TouchEvent`]s.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use kindle_hw::profile::DeviceProfile;

use crate::app_runner::parse_device_profile;
use crate::diff::DamagePlan;
use crate::font::FontRegistry;
use crate::headless::HeadlessBackend;
use crate::input::TouchEvent;
use crate::kindle_loop::EventLoopCore;
use crate::runtime::{DisplayBackend, EinkApp, EinkRuntime};
use crate::stylus::{StylusEvent, StylusSample, StylusTool};
use crate::surface::Rotation;
use crate::theme::ThemeMetrics;
use crate::types::RefreshIntent;

const MAX_HTTP_HEADER_LINES: usize = 64;
const MAX_HTTP_LINE_BYTES: usize = 4096;

/// Configuration for [`serve_preview`].
#[derive(Clone, Debug)]
pub struct PreviewConfig {
    /// TCP socket address to bind (e.g. `"127.0.0.1:7878"` or `"127.0.0.1:0"`).
    pub bind_addr: String,
    pub initial_profile: DeviceProfile,
    pub initial_dark_mode: bool,
    pub initial_landscape: bool,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:7878".to_owned(),
            initial_profile: DeviceProfile::Scribe,
            initial_dark_mode: false,
            initial_landscape: false,
        }
    }
}

/// Minimal HTTP response produced by [`PreviewSession::handle_request`].
#[derive(Clone, Debug)]
pub struct PreviewResponse {
    pub status: &'static str,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

/// Stateful desktop preview session owning an [`EinkRuntime<App, HeadlessBackend>`].
pub struct PreviewSession<App: EinkApp> {
    runtime: EinkRuntime<App, HeadlessBackend>,
    profile: DeviceProfile,
    landscape: bool,
    heatmap: bool,
}

impl<App: EinkApp> PreviewSession<App> {
    /// Create a preview session and render frame 0 immediately.
    pub fn new(app: App, fonts: FontRegistry, config: &PreviewConfig) -> io::Result<Self> {
        let rotation = if config.initial_landscape {
            Rotation::Deg90
        } else {
            Rotation::Deg0
        };
        let backend = HeadlessBackend::new_for_profile(config.initial_profile, rotation, false);
        let theme = ThemeMetrics::for_profile_oriented(
            config.initial_profile,
            config.initial_landscape,
            config.initial_dark_mode,
        );
        let mut runtime = EinkRuntime::new(app, backend, theme).with_fonts(fonts);
        let _ = runtime.render_frame(RefreshIntent::Auto)?;
        Ok(Self {
            runtime,
            profile: config.initial_profile,
            landscape: config.initial_landscape,
            heatmap: false,
        })
    }

    #[inline]
    pub fn runtime(&self) -> &EinkRuntime<App, HeadlessBackend> {
        &self.runtime
    }

    #[inline]
    pub fn runtime_mut(&mut self) -> &mut EinkRuntime<App, HeadlessBackend> {
        &mut self.runtime
    }

    /// Switch simulated device profile (`Scribe` vs `Paperwhite6`) while
    /// preserving live application state and forcing a full repaint.
    pub fn switch_profile(&mut self, profile: DeviceProfile) -> io::Result<DamagePlan> {
        self.profile = profile;
        let rotation = if self.landscape {
            Rotation::Deg90
        } else {
            Rotation::Deg0
        };
        let dark = self.runtime.theme().dark_surface;
        *self.runtime.backend_mut() = HeadlessBackend::new_for_profile(profile, rotation, false);
        self.runtime
            .set_theme(ThemeMetrics::for_profile_oriented(profile, self.landscape, dark));
        self.runtime.force_full_repaint()
    }

    /// Toggle portrait/landscape orientation and repaint.
    pub fn toggle_rotation(&mut self) -> io::Result<DamagePlan> {
        self.landscape = !self.landscape;
        let rotation = if self.landscape {
            Rotation::Deg90
        } else {
            Rotation::Deg0
        };
        let dark = self.runtime.theme().dark_surface;
        self.runtime.backend_mut().set_rotation(rotation);
        self.runtime
            .set_theme(ThemeMetrics::for_profile_oriented(self.profile, self.landscape, dark));
        self.runtime.force_full_repaint()
    }

    /// Toggle light/dark theme surface and repaint.
    pub fn toggle_dark_mode(&mut self) -> io::Result<DamagePlan> {
        let next = !self.runtime.theme().dark_surface;
        self.runtime.set_dark_mode(next);
        self.runtime.force_full_repaint()
    }

    /// Handle one HTTP request `(method, target)` and return a [`PreviewResponse`].
    pub fn handle_request(&mut self, method: &str, target: &str) -> PreviewResponse {
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, q),
            None => (target, ""),
        };

        match (method, path) {
            ("GET", "/" | "/index.html") => PreviewResponse {
                status: "200 OK",
                content_type: "text/html; charset=utf-8",
                body: VIEWER_HTML.as_bytes().to_vec(),
            },
            ("GET", "/frame.png") => {
                let want_heatmap = query_param(query, "heatmap")
                    .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                    .unwrap_or(self.heatmap);
                let png = if want_heatmap {
                    self.runtime.backend().encode_waveform_heatmap_png()
                } else {
                    self.runtime.backend().encode_png()
                };
                match png {
                    Ok(bytes) => PreviewResponse {
                        status: "200 OK",
                        content_type: "image/png",
                        body: bytes,
                    },
                    Err(err) => PreviewResponse {
                        status: "500 Internal Server Error",
                        content_type: "text/plain; charset=utf-8",
                        body: format!("PNG encode error: {err}").into_bytes(),
                    },
                }
            }
            ("GET", "/api/state") => PreviewResponse {
                status: "200 OK",
                content_type: "application/json; charset=utf-8",
                body: self.state_json().into_bytes(),
            },
            ("GET", "/api/layout") => PreviewResponse {
                status: "200 OK",
                content_type: "application/json; charset=utf-8",
                body: arena_layout_json(self.runtime.arena(), self.runtime.theme()).into_bytes(),
            },
            ("POST", "/api/touch") => {
                let kind = query_param(query, "kind").unwrap_or("");
                let x = query_param(query, "x")
                    .and_then(|v| v.parse::<i32>().ok())
                    .unwrap_or(0);
                let y = query_param(query, "y")
                    .and_then(|v| v.parse::<i32>().ok())
                    .unwrap_or(0);
                let t = query_param(query, "t")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                let event = match kind {
                    "down" => Some(TouchEvent::Down { x, y, time_ms: t }),
                    "move" => Some(TouchEvent::Move { x, y, time_ms: t }),
                    "up" => Some(TouchEvent::Up { x, y, time_ms: t }),
                    "cancel" => Some(TouchEvent::Cancel),
                    _ => None,
                };
                if let Some(ev) = event {
                    let _ = self.runtime.handle_touch(ev);
                    PreviewResponse {
                        status: "200 OK",
                        content_type: "application/json; charset=utf-8",
                        body: self.state_json().into_bytes(),
                    }
                } else {
                    PreviewResponse {
                        status: "400 Bad Request",
                        content_type: "text/plain; charset=utf-8",
                        body: b"invalid touch kind (expected down|move|up|cancel)".to_vec(),
                    }
                }
            }
            ("POST", "/api/profile") => {
                let dev = query_param(query, "device").unwrap_or("ksc");
                let Some(profile) = parse_device_profile(dev) else {
                    return PreviewResponse {
                        status: "400 Bad Request",
                        content_type: "text/plain; charset=utf-8",
                        body: b"unknown device profile (expected pw5|pw6|kpw6|scribe|ksc|scribe2|scribe3|scribe3-nofrontlight)".to_vec(),
                    };
                };
                let _ = self.switch_profile(profile);
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: self.state_json().into_bytes(),
                }
            }
            ("POST", "/api/stylus") => {
                let kind = query_param(query, "kind").unwrap_or("down");
                let x = query_param(query, "x").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                let y = query_param(query, "y").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                let t = query_param(query, "t").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let ev = match kind {
                    "down" => Some(TouchEvent::Down { x, y, time_ms: t }),
                    "move" => Some(TouchEvent::Move { x, y, time_ms: t }),
                    "up" => Some(TouchEvent::Up { x, y, time_ms: t }),
                    "hover_end" => Some(TouchEvent::Cancel),
                    _ => None,
                };
                if let Some(ev) = ev {
                    let _ = self.runtime.handle_touch(ev);
                    PreviewResponse {
                        status: "200 OK",
                        content_type: "application/json; charset=utf-8",
                        body: self.state_json().into_bytes(),
                    }
                } else {
                    PreviewResponse {
                        status: "400 Bad Request",
                        content_type: "text/plain; charset=utf-8",
                        body: b"invalid stylus kind (expected down|move|up|hover_end)".to_vec(),
                    }
                }
            }
            ("POST", "/api/dark") => {
                let _ = self.toggle_dark_mode();
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: self.state_json().into_bytes(),
                }
            }
            ("POST", "/api/rotate") => {
                let _ = self.toggle_rotation();
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: self.state_json().into_bytes(),
                }
            }
            ("POST", "/api/heatmap") => {
                self.heatmap = !self.heatmap;
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: self.state_json().into_bytes(),
                }
            }
            ("POST", "/api/refresh") => {
                let _ = self.runtime.force_full_repaint();
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: self.state_json().into_bytes(),
                }
            }
            _ => PreviewResponse {
                status: "404 Not Found",
                content_type: "text/plain; charset=utf-8",
                body: b"Not Found".to_vec(),
            },
        }
    }

    fn state_json(&self) -> String {
        let theme = self.runtime.theme();
        let profile_str = if self.profile.is_scribe() {
            "ksc"
        } else {
            "kpw6"
        };
        let (dirty_pct, regions_json) = if let Some(last) = self.runtime.backend().last_frame() {
            let mut regions = String::from("[");
            for (idx, r) in last.plan.active_regions().iter().enumerate() {
                if idx > 0 {
                    regions.push(',');
                }
                let wf = format!("{:?}", r.waveform);
                let cls = format!("{:?}", r.class);
                regions.push_str(&format!(
                    "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"waveform\":\"{}\",\"class\":\"{}\",\"flashing\":{},\"force_mono\":{}}}",
                    r.rect.x,
                    r.rect.y,
                    r.rect.width,
                    r.rect.height,
                    wf,
                    cls,
                    r.flashing,
                    last.plan.region_force_monochrome(idx)
                ));
            }
            regions.push(']');
            ((last.dirty_ratio * 100.0 * 10.0).round() / 10.0, regions)
        } else {
            (0.0, "[]".to_owned())
        };

        format!(
            "{{\"frame\":{},\"profile\":\"{}\",\"profile_id\":\"{}\",\"logical_w\":{},\"logical_h\":{},\"physical_w\":{},\"physical_h\":{},\"dark\":{},\"landscape\":{},\"heatmap\":{},\"dirty_pct\":{:.1},\"regions\":{}}}",
            self.runtime.frame_count(),
            profile_str,
            self.profile.id(),
            theme.logical_width,
            theme.logical_height,
            theme.physical_width,
            theme.physical_height,
            theme.dark_surface,
            self.landscape,
            self.heatmap,
            dirty_pct,
            regions_json
        )
    }

    /// Dispatch an initial or scripted application action on the preview runtime.
    pub fn dispatch_action(&mut self, action: App::Action) -> io::Result<()> {
        let _ = self.runtime.dispatch(action)?;
        Ok(())
    }
}

/// Launch a blocking zero-dependency HTTP preview server serving `app` on
/// `config.bind_addr` until `app` requests quit or the process is interrupted.
pub fn serve_preview<App: EinkApp>(
    app: App,
    fonts: FontRegistry,
    config: PreviewConfig,
) -> io::Result<()> {
    serve_preview_with_actions(app, fonts, config, std::iter::empty())
}

/// Variant of [`serve_preview`] that dispatches `initial_actions` (such as
/// deferred cover warming) immediately after the initial render so the first
/// preview frame already contains warmed thumbnails and state.
pub fn serve_preview_with_actions<App: EinkApp>(
    app: App,
    fonts: FontRegistry,
    config: PreviewConfig,
    initial_actions: impl IntoIterator<Item = App::Action>,
) -> io::Result<()> {
    let listener = TcpListener::bind(&config.bind_addr)?;
    let addr = listener.local_addr()?;
    let mut session = PreviewSession::new(app, fonts, &config)?;
    for action in initial_actions {
        session.dispatch_action(action)?;
    }
    eprintln!("kindle-eink-ui desktop preview listening at http://{addr}/");

    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        let _ = handle_connection(&mut stream, &mut session);
        if session.runtime().should_quit() {
            break;
        }
    }
    Ok(())
}

/// High-parity desktop preview server backed by [`EventLoopCore`], pumping both
/// `AppProxy` background worker completions and `TimerQueue` expirations
/// alongside non-blocking HTTP requests.
pub fn serve_preview_with_event_loop<App, Setup>(
    app: App,
    fonts: FontRegistry,
    config: PreviewConfig,
    setup: Setup,
) -> io::Result<()>
where
    App: EinkApp,
    App::Action: Send + 'static,
    Setup: FnOnce(&mut EventLoopCore<App, HeadlessBackend>),
{
    let listener = TcpListener::bind(&config.bind_addr)?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;

    let rotation = if config.initial_landscape {
        Rotation::Deg90
    } else {
        Rotation::Deg0
    };
    let backend = HeadlessBackend::new_for_profile(config.initial_profile, rotation, false);
    let theme = ThemeMetrics::for_profile_oriented(
        config.initial_profile,
        config.initial_landscape,
        config.initial_dark_mode,
    );
    let runtime = EinkRuntime::new(app, backend, theme).with_fonts(fonts);
    let mut core = EventLoopCore::new(runtime)?;
    setup(&mut core);
    let _ = core.render_initial_frame()?;

    let mut profile = config.initial_profile;
    let mut landscape = config.initial_landscape;
    let mut heatmap = false;
    eprintln!("kindle-eink-ui desktop preview (live event loop) listening at http://{addr}/");

    loop {
        let _ = core.drain_proxy_actions();
        let _ = core.poll_timers(Instant::now());

        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = handle_event_loop_connection(
                    &mut stream,
                    &mut core,
                    &mut profile,
                    &mut landscape,
                    &mut heatmap,
                );
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(16));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(16));
            }
        }
        if core.runtime().should_quit() {
            break;
        }
    }
    Ok(())
}

fn handle_event_loop_connection<App>(
    stream: &mut TcpStream,
    core: &mut EventLoopCore<App, HeadlessBackend>,
    profile: &mut DeviceProfile,
    landscape: &mut bool,
    heatmap: &mut bool,
) -> io::Result<()>
where
    App: EinkApp,
    App::Action: Send + 'static,
{
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 || req_line.len() > MAX_HTTP_LINE_BYTES {
        return Ok(());
    }
    let mut header_buf = String::new();
    for _ in 0..MAX_HTTP_HEADER_LINES {
        header_buf.clear();
        let n = reader.read_line(&mut header_buf)?;
        if n == 0 || header_buf == "\r\n" || header_buf == "\n" {
            break;
        }
    }

    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    let resp = match (method, path) {
        ("GET", "/") => PreviewResponse {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            body: VIEWER_HTML.as_bytes().to_vec(),
        },
        ("GET", "/frame.png") => {
            let show_hm = query_param(query, "heatmap").map_or(*heatmap, |v| v == "1" || v == "true");
            let png = if show_hm {
                core.runtime().backend().encode_waveform_heatmap_png()
            } else {
                core.runtime().backend().encode_png()
            }
            .unwrap_or_default();
            PreviewResponse {
                status: "200 OK",
                content_type: "image/png",
                body: png,
            }
        }
        ("POST", "/api/touch") => {
            let kind = query_param(query, "kind").unwrap_or("down");
            let x = query_param(query, "x").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            let y = query_param(query, "y").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            let t = query_param(query, "t").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let ev = match kind {
                "down" => Some(TouchEvent::Down { x, y, time_ms: t }),
                "move" => Some(TouchEvent::Move { x, y, time_ms: t }),
                "up" => Some(TouchEvent::Up { x, y, time_ms: t }),
                "cancel" => Some(TouchEvent::Cancel),
                _ => None,
            };
            if let Some(ev) = ev {
                let _ = core.handle_touch(ev);
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
                }
            } else {
                PreviewResponse {
                    status: "400 Bad Request",
                    content_type: "text/plain; charset=utf-8",
                    body: b"invalid touch kind".to_vec(),
                }
            }
        }
        ("POST", "/api/stylus") => {
            let kind = query_param(query, "kind").unwrap_or("down");
            let x = query_param(query, "x").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            let y = query_param(query, "y").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            let pressure = query_param(query, "pressure").and_then(|v| v.parse::<u16>().ok()).unwrap_or(2048);
            let t = query_param(query, "t").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let tool = match query_param(query, "tool").unwrap_or("pen") {
                "eraser" | "rubber" => StylusTool::Rubber,
                _ => StylusTool::Pen,
            };
            let sample = StylusSample {
                x,
                y,
                pressure,
                max_pressure: 4095,
                tilt_x: 0,
                tilt_y: 0,
                distance: 0,
                tool,
                side_button: false,
                time_ms: t,
            };
            let ev = match kind {
                "down" => Some(StylusEvent::Down(sample)),
                "move" => Some(StylusEvent::Move(sample)),
                "up" => Some(StylusEvent::Up(sample)),
                "hover_end" => Some(StylusEvent::HoverEnd { time_ms: t }),
                _ => None,
            };
            if let Some(ev) = ev {
                let _ = core.handle_stylus(ev);
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
                }
            } else {
                PreviewResponse {
                    status: "400 Bad Request",
                    content_type: "text/plain; charset=utf-8",
                    body: b"invalid stylus kind".to_vec(),
                }
            }
        }
        ("POST", "/api/profile") => {
            let dev = query_param(query, "device").unwrap_or("ksc");
            if let Some(next_prof) = parse_device_profile(dev) {
                *profile = next_prof;
                let rot = if *landscape { Rotation::Deg90 } else { Rotation::Deg0 };
                let dark = core.runtime().theme().dark_surface;
                *core.runtime_mut().backend_mut() = HeadlessBackend::new_for_profile(next_prof, rot, false);
                core.runtime_mut()
                    .set_theme(ThemeMetrics::for_profile_oriented(next_prof, *landscape, dark));
                let _ = core.runtime_mut().force_full_repaint();
                PreviewResponse {
                    status: "200 OK",
                    content_type: "application/json; charset=utf-8",
                    body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
                }
            } else {
                PreviewResponse {
                    status: "400 Bad Request",
                    content_type: "text/plain; charset=utf-8",
                    body: b"unknown device profile".to_vec(),
                }
            }
        }
        ("POST", "/api/dark") => {
            let next = !core.runtime().theme().dark_surface;
            core.runtime_mut().set_dark_mode(next);
            let _ = core.runtime_mut().force_full_repaint();
            PreviewResponse {
                status: "200 OK",
                content_type: "application/json; charset=utf-8",
                body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
            }
        }
        ("POST", "/api/rotate") => {
            *landscape = !*landscape;
            let rot = if *landscape { Rotation::Deg90 } else { Rotation::Deg0 };
            let dark = core.runtime().theme().dark_surface;
            core.runtime_mut().backend_mut().set_rotation(rot);
            core.runtime_mut()
                .set_theme(ThemeMetrics::for_profile_oriented(*profile, *landscape, dark));
            let _ = core.runtime_mut().force_full_repaint();
            PreviewResponse {
                status: "200 OK",
                content_type: "application/json; charset=utf-8",
                body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
            }
        }
        ("POST", "/api/heatmap") => {
            *heatmap = !*heatmap;
            PreviewResponse {
                status: "200 OK",
                content_type: "application/json; charset=utf-8",
                body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
            }
        }
        ("POST", "/api/refresh") => {
            let _ = core.runtime_mut().force_full_repaint();
            PreviewResponse {
                status: "200 OK",
                content_type: "application/json; charset=utf-8",
                body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
            }
        }
        ("GET", "/api/state") => PreviewResponse {
            status: "200 OK",
            content_type: "application/json; charset=utf-8",
            body: core_state_json(core.runtime(), *profile, *landscape, *heatmap).into_bytes(),
        },
        ("GET", "/api/layout") => PreviewResponse {
            status: "200 OK",
            content_type: "application/json; charset=utf-8",
            body: arena_layout_json(core.runtime().arena(), core.runtime().theme()).into_bytes(),
        },
        _ => PreviewResponse {
            status: "404 Not Found",
            content_type: "text/plain; charset=utf-8",
            body: b"Not Found".to_vec(),
        },
    };

    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

fn core_state_json<App: EinkApp>(
    runtime: &EinkRuntime<App, HeadlessBackend>,
    profile: DeviceProfile,
    landscape: bool,
    heatmap: bool,
) -> String {
    let theme = runtime.theme();
    let profile_str = if profile.is_scribe() { "ksc" } else { "kpw6" };
    let (dirty_pct, regions_json) = if let Some(last) = runtime.backend().last_frame() {
        let mut regions = String::from("[");
        for (idx, r) in last.plan.active_regions().iter().enumerate() {
            if idx > 0 {
                regions.push(',');
            }
            let wf = format!("{:?}", r.waveform);
            let cls = format!("{:?}", r.class);
            regions.push_str(&format!(
                "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"waveform\":\"{}\",\"class\":\"{}\",\"flashing\":{},\"force_mono\":{}}}",
                r.rect.x,
                r.rect.y,
                r.rect.width,
                r.rect.height,
                wf,
                cls,
                r.flashing,
                last.plan.region_force_monochrome(idx)
            ));
        }
        regions.push(']');
        ((last.dirty_ratio * 100.0 * 10.0).round() / 10.0, regions)
    } else {
        (0.0, "[]".to_owned())
    };
    format!(
        "{{\"frame\":{},\"profile\":\"{}\",\"profile_id\":\"{}\",\"logical_w\":{},\"logical_h\":{},\"physical_w\":{},\"physical_h\":{},\"dark\":{},\"landscape\":{},\"heatmap\":{},\"dirty_pct\":{:.1},\"regions\":{}}}",
        runtime.frame_count(),
        profile_str,
        profile.id(),
        theme.logical_width,
        theme.logical_height,
        theme.physical_width,
        theme.physical_height,
        theme.dark_surface,
        landscape,
        heatmap,
        dirty_pct,
        regions_json,
    )
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn collect_node_labels<A>(
    arena: &crate::arena::FrameArena<A>,
    node_idx: u32,
    texts: &mut Vec<String>,
    icons: &mut Vec<String>,
) {
    let Some(node) = arena.nodes.get(node_idx as usize) else {
        return;
    };
    match &node.kind {
        crate::arena::NodeKind::Text {
            text_start,
            text_len,
            ..
        } => {
            let start = *text_start as usize;
            let end = start.saturating_add(*text_len as usize).min(arena.strings.len());
            if let Some(slice) = arena.strings.get(start..end) {
                let trimmed = slice.trim();
                if !trimmed.is_empty() {
                    texts.push(trimmed.to_owned());
                }
            }
        }
        crate::arena::NodeKind::Icon { icon, .. } => {
            icons.push(format!("{icon:?}"));
        }
        _ => {}
    }
    let mut child = node.first_child;
    while let Some(cid) = child {
        collect_node_labels(arena, cid, texts, icons);
        child = arena.nodes.get(cid as usize).and_then(|n| n.next_sibling);
    }
}

fn arena_layout_json<A>(arena: &crate::arena::FrameArena<A>, theme: &ThemeMetrics) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str(&format!(
        "{{\"logical_w\":{},\"logical_h\":{},\"min_touch\":{},\"dark\":{},",
        theme.logical_width, theme.logical_height, theme.touch, theme.dark_surface
    ));

    // Active modal barriers.
    out.push_str("\"modal_barriers\":[");
    for (i, (rect, hb_start)) in arena.resolved_modal_barriers.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"hb_start\":{}}}",
            rect.x, rect.y, rect.w, rect.h, hb_start
        ));
    }
    out.push_str("],\"hit_boxes\":[");

    for (idx, hb) in arena.hit_boxes.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let mut texts = Vec::new();
        let mut icons = Vec::new();
        collect_node_labels(arena, hb.node.0, &mut texts, &mut icons);
        let label = texts.join(" | ");
        let cx = hb.touch_rect.x + hb.touch_rect.w / 2;
        let cy = hb.touch_rect.y + hb.touch_rect.h / 2;
        let blocked = arena
            .resolved_modal_barriers
            .iter()
            .any(|(r, start)| r.contains(cx, cy) && idx < *start);
        out.push_str(&format!(
            "{{\"idx\":{},\"node\":{},\"visual\":[{},{},{},{}],\"touch\":[{},{},{},{}],\"blocked\":{},\"press\":\"{:?}\",\"label\":",
            idx,
            hb.node.0,
            hb.visual_rect.x,
            hb.visual_rect.y,
            hb.visual_rect.w,
            hb.visual_rect.h,
            hb.touch_rect.x,
            hb.touch_rect.y,
            hb.touch_rect.w,
            hb.touch_rect.h,
            blocked,
            hb.press_style,
        ));
        push_json_str(&mut out, &label);
        out.push_str(",\"icons\":[");
        for (ii, ic) in icons.iter().enumerate() {
            if ii > 0 {
                out.push(',');
            }
            push_json_str(&mut out, ic);
        }
        out.push_str("]}");
    }

    out.push_str("],\"long_press_boxes\":[");
    for (idx, hb) in arena.long_press_hit_boxes.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let mut texts = Vec::new();
        let mut icons = Vec::new();
        collect_node_labels(arena, hb.node.0, &mut texts, &mut icons);
        let label = texts.join(" | ");
        out.push_str(&format!(
            "{{\"idx\":{},\"node\":{},\"visual\":[{},{},{},{}],\"touch\":[{},{},{},{}],\"label\":",
            idx,
            hb.node.0,
            hb.visual_rect.x,
            hb.visual_rect.y,
            hb.visual_rect.w,
            hb.visual_rect.h,
            hb.touch_rect.x,
            hb.touch_rect.y,
            hb.touch_rect.w,
            hb.touch_rect.h,
        ));
        push_json_str(&mut out, &label);
        out.push('}');
    }

    out.push_str("],\"texts\":[");
    let mut first_text = true;
    for (idx, node) in arena.nodes.iter().enumerate() {
        if let crate::arena::NodeKind::Text {
            text_start,
            text_len,
            ..
        } = &node.kind
            && let Some(rect) = arena.rects.get(idx)
        {
            let start = *text_start as usize;
            let end = start.saturating_add(*text_len as usize).min(arena.strings.len());
            if let Some(slice) = arena.strings.get(start..end) {
                let trimmed = slice.trim();
                if !trimmed.is_empty() {
                    if !first_text {
                        out.push(',');
                    }
                    first_text = false;
                    out.push_str(&format!(
                        "{{\"node\":{},\"rect\":[{},{},{},{}],\"text\":",
                        idx, rect.x, rect.y, rect.w, rect.h
                    ));
                    push_json_str(&mut out, trimmed);
                    out.push('}');
                }
            }
        }
    }

    out.push_str("],\"images\":[");
    let mut first_img = true;
    for (idx, node) in arena.nodes.iter().enumerate() {
        if let crate::arena::NodeKind::Image { .. } = &node.kind
            && let Some(rect) = arena.rects.get(idx)
        {
            if !first_img {
                out.push(',');
            }
            first_img = false;
            out.push_str(&format!(
                "{{\"node\":{},\"rect\":[{},{},{},{}]}}",
                idx, rect.x, rect.y, rect.w, rect.h
            ));
        }
    }
    out.push_str("]}");
    out
}

fn handle_connection<App: EinkApp>(
    stream: &mut TcpStream,
    session: &mut PreviewSession<App>,
) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    if req_line.len() > MAX_HTTP_LINE_BYTES {
        return Ok(());
    }

    // Drain request headers cleanly up to the blank CRLF separator.
    let mut header_buf = String::new();
    for _ in 0..MAX_HTTP_HEADER_LINES {
        header_buf.clear();
        let n = reader.read_line(&mut header_buf)?;
        if n == 0 || header_buf == "\r\n" || header_buf == "\n" {
            break;
        }
    }

    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let resp = session.handle_request(method, target);

    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(v);
        }
    }
    None
}

const VIEWER_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Kindle E-Ink UI Desktop Preview</title>
<style>
  :root { color-scheme: light dark; }
  body {
    margin: 0; padding: 16px;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: #1e1f22; color: #eceef2;
    display: flex; flex-direction: column; align-items: center; gap: 12px;
  }
  .bar {
    display: flex; flex-wrap: wrap; align-items: center; gap: 8px;
    background: #2b2d31; padding: 8px 12px; border-radius: 8px;
    border: 1px solid #3c3f46;
  }
  button {
    background: #383a40; color: #f2f3f5; border: 1px solid #52555e;
    border-radius: 5px; padding: 6px 12px; cursor: pointer; font-size: 13px;
  }
  button.active { background: #ffffff; color: #111111; border-color: #ffffff; font-weight: 600; }
  button:hover { opacity: 0.9; }
  .meta { font-size: 12px; color: #b5bac1; font-family: ui-monospace, SFMono-Regular, monospace; }
  .bezel {
    background: #111; padding: 18px; border-radius: 16px;
    box-shadow: 0 12px 40px rgba(0,0,0,0.45); border: 2px solid #333;
  }
  canvas {
    display: block; background: #fff; cursor: crosshair;
    touch-action: none; image-rendering: auto;
    max-height: 82vh; max-width: 92vw;
  }
</style>
</head>
<body>
  <div class="bar">
    <button id="btn-ksc" onclick="setProfile('ksc')">KSC (930x1240)</button>
    <button id="btn-kpw6" onclick="setProfile('kpw6')">KPW6 (636x848)</button>
    <button id="btn-rot" onclick="postAction('/api/rotate')">Rotate</button>
    <button id="btn-dark" onclick="postAction('/api/dark')">Dark Mode</button>
    <button id="btn-heat" onclick="postAction('/api/heatmap')">EPDC Heatmap</button>
    <button onclick="postAction('/api/refresh')">CleanFlash</button>
    <span class="meta" id="hud">loading...</span>
  </div>
  <div class="bezel">
    <canvas id="screen" width="930" height="1240"></canvas>
  </div>
<script>
const canvas = document.getElementById('screen');
const ctx = canvas.getContext('2d');
const hud = document.getElementById('hud');
let state = { logical_w: 930, logical_h: 1240, profile: 'ksc', dark: false, heatmap: false, frame: 0 };
let pointerDown = false;
let lastMoveTs = 0;
let seq = 0;

function updateButtons() {
  document.getElementById('btn-ksc').classList.toggle('active', state.profile === 'ksc');
  document.getElementById('btn-kpw6').classList.toggle('active', state.profile === 'kpw6');
  document.getElementById('btn-dark').classList.toggle('active', !!state.dark);
  document.getElementById('btn-heat').classList.toggle('active', !!state.heatmap);
  const wfs = (state.regions || []).map(r => r.waveform + (r.flashing ? '*' : '')).join(',');
  hud.textContent = `frame #${state.frame} | ${state.logical_w}x${state.logical_h} | dirty ${state.dirty_pct}% | regions [${wfs}]`;
}

function redrawFrame() {
  const img = new Image();
  const mySeq = ++seq;
  img.onload = () => {
    if (mySeq !== seq) return;
    canvas.width = img.naturalWidth;
    canvas.height = img.naturalHeight;
    ctx.drawImage(img, 0, 0);
  };
  img.src = `/frame.png?heatmap=${state.heatmap ? 1 : 0}&seq=${mySeq}`;
}

async function syncState(newState) {
  state = newState;
  updateButtons();
  redrawFrame();
}

async function postAction(url) {
  const r = await fetch(url, { method: 'POST' });
  if (r.ok) await syncState(await r.json());
}

function setProfile(dev) { postAction(`/api/profile?device=${dev}`); }

function toLogical(ev) {
  const rect = canvas.getBoundingClientRect();
  const rx = (ev.clientX - rect.left) / Math.max(1, rect.width);
  const ry = (ev.clientY - rect.top) / Math.max(1, rect.height);
  return {
    x: Math.round(Math.max(0, Math.min(1, rx)) * state.logical_w),
    y: Math.round(Math.max(0, Math.min(1, ry)) * state.logical_h),
    t: Math.round(ev.timeStamp)
  };
}

canvas.addEventListener('pointerdown', async (ev) => {
  ev.preventDefault();
  canvas.setPointerCapture(ev.pointerId);
  pointerDown = true;
  const p = toLogical(ev);
  await postAction(`/api/touch?kind=down&x=${p.x}&y=${p.y}&t=${p.t}`);
});

canvas.addEventListener('pointermove', async (ev) => {
  if (!pointerDown) return;
  const now = performance.now();
  if (now - lastMoveTs < 40) return;
  lastMoveTs = now;
  const p = toLogical(ev);
  await postAction(`/api/touch?kind=move&x=${p.x}&y=${p.y}&t=${p.t}`);
});

canvas.addEventListener('pointerup', async (ev) => {
  if (!pointerDown) return;
  pointerDown = false;
  const p = toLogical(ev);
  await postAction(`/api/touch?kind=up&x=${p.x}&y=${p.y}&t=${p.t}`);
});

canvas.addEventListener('pointercancel', async () => {
  if (!pointerDown) return;
  pointerDown = false;
  await postAction('/api/touch?kind=cancel');
});

fetch('/api/state').then(r => r.json()).then(syncState);
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arena::Ui;
    use crate::runtime::AppContext;
    use crate::types::{Align, BoxStyle, Gray, Justify, LayoutStyle, PressStyle, TextStyle};

    struct CounterApp {
        taps: u32,
    }

    impl EinkApp for CounterApp {
        type Action = ();

        fn update(&mut self, _: (), ctx: &mut AppContext<()>) {
            self.taps += 1;
            ctx.request_refresh(RefreshIntent::UiNormal);
        }

        fn view(&self, ui: &mut Ui<'_, ()>) {
            let t = *ui.theme();
            let root = ui.panel(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::Center),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    ui.text(
                        &format!("Taps: {}", self.taps),
                        TextStyle::new(t.title_size, t.palette.ink),
                    );
                },
            );
            ui.on_touch(root, (), PressStyle::InvertBinary);
        }
    }

    #[test]
    fn preview_session_handles_html_png_heatmap_profile_dark_and_touch() {
        let cfg = PreviewConfig::default();
        let mut session =
            PreviewSession::new(CounterApp { taps: 0 }, FontRegistry::new_fallback(), &cfg)
                .expect("preview session");

        let index = session.handle_request("GET", "/");
        assert_eq!(index.status, "200 OK");
        assert!(String::from_utf8_lossy(&index.body).contains("<canvas"));

        let png = session.handle_request("GET", "/frame.png");
        assert_eq!(png.status, "200 OK");
        assert_eq!(&png.body[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

        let heat = session.handle_request("GET", "/frame.png?heatmap=1");
        assert_eq!(heat.status, "200 OK");
        assert_eq!(heat.body[25], 2); // RGB8 PNG color type

        // Tap center of screen -> CounterApp increments taps.
        let down = session.handle_request("POST", "/api/touch?kind=down&x=465&y=620&t=10");
        assert_eq!(down.status, "200 OK");
        let up = session.handle_request("POST", "/api/touch?kind=up&x=465&y=620&t=80");
        assert_eq!(up.status, "200 OK");
        assert_eq!(session.runtime().app().taps, 1);

        // Switch to KPW6 + Dark mode + Rotate.
        let kpw = session.handle_request("POST", "/api/profile?device=kpw6");
        assert_eq!(kpw.status, "200 OK");
        assert!(String::from_utf8_lossy(&kpw.body).contains("\"profile\":\"kpw6\""));
        assert_eq!(session.runtime().theme().logical_width, 636);

        let dark = session.handle_request("POST", "/api/dark");
        assert_eq!(dark.status, "200 OK");
        assert!(session.runtime().theme().dark_surface);
        assert_eq!(session.runtime().theme().palette.paper, Gray(0x11));

        let rot = session.handle_request("POST", "/api/rotate");
        assert_eq!(rot.status, "200 OK");
        assert_eq!(session.runtime().theme().logical_width, 848);

        let missing = session.handle_request("GET", "/unknown");
        assert_eq!(missing.status, "404 Not Found");
    }
}
