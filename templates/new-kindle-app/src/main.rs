//! Canonical native `kindle-eink-ui` starter application.
//!
//! Demonstrates the Stage 5 SDK architecture with zero Slint and zero `clap`:
//! - Manual `std::env::args()` CLI parser (`--preview`, `--headless`, `--data-dir`,
//!   `--profile`, `--dark`, `--landscape`).
//! - Single-`mmap` shared fonts from `/var/local/kindle-shared` via
//!   [`SharedFontBundle`] with persistent `KGLC` warm-glyph cache.
//! - Immediate-mode [`EinkApp`] driving live dark mode (`ctx.set_dark_mode`),
//!   frontlight (`ctx.set_frontlight`), and auto-dismissing toast timers
//!   (`ctx.schedule_timer` / `ctx.cancel_timer`).
//! - Bounded [`BackgroundWorker`] async task dispatch waking the `poll(2)` loop
//!   via `WakePipe` + `AppProxy`.
//! - Split-waveform [`RefreshIntent::FastFirstScreen`] (`fast_text: true`) for
//!   sub-260ms cold first screen on Kindle MTK EPDC hardware.
//! - Supervisor `KIPC` v2 + `SCM_RIGHTS` FD adoption on Linux via
//!   `open_hardware_with_supervisor` + `run_kindle_event_loop_with_stylus`.
//! - Interactive desktop preview (`--preview`) via `serve_preview` and offline
//!   `HeadlessBackend` verification (`--headless`).
//! - `KHOT0001` hot-pages recording via `kindle_hot_pages::record_current_exe`
//!   on clean exit.

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kindle_eink_ui::{
    Align, AppContext, BackgroundWorker, BoxStyle, Edges, EinkApp, EinkRuntime, Gesture,
    HeadlessBackend, IconId, Justify, LayoutStyle, PreviewConfig, RefreshIntent, Rotation,
    SharedFontBundle, TextStyle, ThemeMetrics, Ui, action_button, bottom_nav, frontlight_panel,
    modal_backdrop, page_header, serve_preview, tab_strip, toast, toggle_row,
};
#[cfg(target_os = "linux")]
use kindle_eink_ui::{
    EventLoopCore, FrontlightControl, KindleRunConfig, SysfsFrontlightBackend,
    open_hardware_with_supervisor, run_kindle_event_loop_with_stylus,
};
use kindle_hot_pages::{RecordConfig, record_current_exe};
#[cfg(target_os = "linux")]
use kindle_hw::frontlight::LightCapabilities;
use kindle_hw::profile::DeviceProfile;
use kindle_hw::refresh::SwipeDirection;

const TOAST_TIMER_ID: u64 = 1;
const DEFAULT_PREVIEW_ADDR: &str = "127.0.0.1:7878";
const DEFAULT_SANS_STEM: &str = "NotoSansSC-Regular";
const DEFAULT_SERIF_STEM: &str = "NotoSerifSC-Regular";

#[derive(Clone, Debug)]
struct CliOptions {
    preview_addr: Option<String>,
    headless: bool,
    data_dir: PathBuf,
    profile: DeviceProfile,
    dark_mode: bool,
    landscape: bool,
    show_help: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        let data_dir = env::var_os("KINDLE_APP_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| env::temp_dir().join("my-kindle-app-data"));
        Self {
            preview_addr: None,
            headless: false,
            data_dir,
            profile: DeviceProfile::Scribe,
            dark_mode: false,
            landscape: false,
            show_help: false,
        }
    }
}

fn parse_cli_args() -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => opts.show_help = true,
            "--preview" => {
                opts.preview_addr = Some(DEFAULT_PREVIEW_ADDR.to_owned());
            }
            "--preview-addr" => {
                let addr = args
                    .next()
                    .ok_or_else(|| "--preview-addr requires a host:port value".to_owned())?;
                opts.preview_addr = Some(addr);
            }
            "--headless" => opts.headless = true,
            "--dark" => opts.dark_mode = true,
            "--landscape" => opts.landscape = true,
            "--data-dir" => {
                let path = args
                    .next()
                    .ok_or_else(|| "--data-dir requires a directory path".to_owned())?;
                opts.data_dir = PathBuf::from(path);
            }
            "--profile" => {
                let name = args
                    .next()
                    .ok_or_else(|| "--profile requires 'scribe' or 'pw6'".to_owned())?;
                opts.profile = match name.as_str() {
                    "scribe" | "ksc" => DeviceProfile::Scribe,
                    "pw6" | "kpw6" | "paperwhite6" => DeviceProfile::Paperwhite6,
                    other => return Err(format!("unknown --profile value: {other}")),
                };
            }
            "--library" => {
                // Accepted from Kindle Library scriptlet launches.
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(opts)
}

fn print_usage() {
    println!(
        "Usage: my-kindle-app [OPTIONS]\n\
         \n\
         Options:\n\
           --preview                 Run desktop HTTP E-ink preview on {DEFAULT_PREVIEW_ADDR}\n\
           --preview-addr <ADDR>     Run desktop HTTP preview on custom host:port\n\
           --headless                Render one FastFirstScreen frame headlessly and exit\n\
           --data-dir <PATH>         App data/cache directory (or KINDLE_APP_DATA_DIR)\n\
           --profile <scribe|pw6>    Simulated device profile for preview/headless\n\
           --dark                    Start in dark mode\n\
           --landscape               Start in landscape orientation\n\
           -h, --help                Show this help message"
    );
}

#[derive(Clone, Debug)]
enum StarterAction {
    SelectTab(usize),
    ToggleDark,
    ToggleFrontlightPanel,
    SetBrightness(u8),
    SetWarmth(u8),
    SetFrontlightPreset(u8, u8),
    RunAsyncTask,
    AsyncTaskFinished(String),
    RecordStartupHotPages(PathBuf),
    DismissToast,
    Quit,
}

struct StarterApp {
    active_tab: usize,
    dark_mode: bool,
    show_frontlight: bool,
    brightness: u8,
    warmth: u8,
    supports_warmth: bool,
    task_running: bool,
    completed_tasks: u32,
    status_line: String,
    toast_message: Option<String>,
    worker: Option<Arc<BackgroundWorker<StarterAction>>>,
}

impl StarterApp {
    fn new(dark_mode: bool, supports_warmth: bool) -> Self {
        Self {
            active_tab: 0,
            dark_mode,
            show_frontlight: false,
            brightness: 12,
            warmth: 6,
            supports_warmth,
            task_running: false,
            completed_tasks: 0,
            status_line: "Ready. Tap 'Run Background Task' to exercise WakePipe + AppProxy."
                .to_owned(),
            toast_message: None,
            worker: None,
        }
    }

    #[cfg(target_os = "linux")]
    fn attach_worker(&mut self, worker: Arc<BackgroundWorker<StarterAction>>) {
        self.worker = Some(worker);
    }

    fn show_toast(&mut self, message: impl Into<String>, ctx: &mut AppContext<StarterAction>) {
        self.toast_message = Some(message.into());
        ctx.schedule_timer(
            TOAST_TIMER_ID,
            Duration::from_secs(3),
            StarterAction::DismissToast,
        );
    }
}

impl EinkApp for StarterApp {
    type Action = StarterAction;

    fn update(&mut self, action: StarterAction, ctx: &mut AppContext<StarterAction>) {
        match action {
            StarterAction::SelectTab(tab) => {
                self.active_tab = tab.min(1);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::ToggleDark => {
                self.dark_mode = !self.dark_mode;
                ctx.set_dark_mode(self.dark_mode);
                let label = if self.dark_mode {
                    "Dark mode enabled"
                } else {
                    "Light mode enabled"
                };
                self.show_toast(label, ctx);
                ctx.request_refresh(RefreshIntent::CleanFlash);
            }
            StarterAction::ToggleFrontlightPanel => {
                self.show_frontlight = !self.show_frontlight;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::SetBrightness(level) => {
                self.brightness = level;
                ctx.set_frontlight(Some(level), None);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::SetWarmth(level) => {
                self.warmth = level;
                ctx.set_frontlight(None, Some(level));
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::SetFrontlightPreset(brightness, warmth) => {
                self.brightness = brightness;
                self.warmth = warmth;
                ctx.set_frontlight(Some(brightness), Some(warmth));
                self.show_toast(format!("Frontlight {brightness}/{warmth}"), ctx);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::RunAsyncTask => {
                let next_id = self.completed_tasks + 1;
                if let Some(worker) = &self.worker {
                    self.task_running = true;
                    self.status_line = format!("Running background job #{next_id}...");
                    let _ = worker.submit_cancelling_previous(move |token| {
                        if token.is_cancelled() {
                            return None;
                        }
                        Some(StarterAction::AsyncTaskFinished(format!(
                            "Background job #{next_id} completed via WakePipe"
                        )))
                    });
                } else {
                    ctx.dispatch(StarterAction::AsyncTaskFinished(format!(
                        "Job #{next_id} completed (synchronous preview mode)"
                    )));
                }
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::AsyncTaskFinished(summary) => {
                self.task_running = false;
                self.completed_tasks += 1;
                self.status_line = summary.clone();
                self.show_toast(summary, ctx);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::RecordStartupHotPages(data_dir) => {
                record_hot_pages(&data_dir);
            }
            StarterAction::DismissToast => {
                self.toast_message = None;
                ctx.cancel_timer(TOAST_TIMER_ID);
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            StarterAction::Quit => {
                ctx.cancel_timer(TOAST_TIMER_ID);
                ctx.quit();
            }
        }
    }

    fn on_gesture(&mut self, gesture: Gesture, ctx: &mut AppContext<StarterAction>) {
        if let Gesture::Swipe { direction, .. } = gesture {
            match direction {
                SwipeDirection::Left => ctx.dispatch(StarterAction::SelectTab(1)),
                SwipeDirection::Right => ctx.dispatch(StarterAction::SelectTab(0)),
                _ => {}
            }
        }
    }

    fn view(&self, ui: &mut Ui<'_, StarterAction>) {
        let t = *ui.theme();
        ui.zstack(LayoutStyle::fill(), |ui| {
            ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                page_header(
                    ui,
                    "Kindle Starter App",
                    Some((IconId::Light, StarterAction::ToggleFrontlightPanel)),
                    Some((IconId::Power, StarterAction::Quit)),
                );
                tab_strip(
                    ui,
                    &[
                        ("Home", StarterAction::SelectTab(0)),
                        ("Settings", StarterAction::SelectTab(1)),
                    ],
                    self.active_tab,
                );

                ui.vstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::all(t.margin))
                        .with_gap(t.gap_md),
                    |ui| {
                        if self.active_tab == 0 {
                            ui.text_with_layout(
                                "Native E-Ink SDK Template",
                                TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
                                LayoutStyle::fill_width(),
                            );
                            ui.text_with_layout(
                                &self.status_line,
                                TextStyle::new(t.body_size, t.palette.secondary).with_max_lines(4),
                                LayoutStyle::fill_width(),
                            );
                            ui.hstack(LayoutStyle::fill_width().with_gap(t.gap_md), |ui| {
                                action_button(
                                    ui,
                                    if self.task_running {
                                        "Running..."
                                    } else {
                                        "Run Background Task"
                                    },
                                    Some(IconId::Refresh),
                                    true,
                                    !self.task_running,
                                    Some(StarterAction::RunAsyncTask),
                                );
                                action_button(
                                    ui,
                                    "Frontlight",
                                    Some(IconId::Light),
                                    false,
                                    true,
                                    Some(StarterAction::ToggleFrontlightPanel),
                                );
                            });
                        } else {
                            toggle_row(
                                ui,
                                "Dark Mode",
                                Some("Toggle hardware EPDC night mode polarity"),
                                self.dark_mode,
                                StarterAction::ToggleDark,
                            );
                            toggle_row(
                                ui,
                                "Frontlight Panel",
                                Some("Open discrete brightness and warmth presets"),
                                self.show_frontlight,
                                StarterAction::ToggleFrontlightPanel,
                            );
                        }
                    },
                );

                if let Some(msg) = &self.toast_message {
                    ui.hstack(
                        LayoutStyle::fill_width()
                            .with_padding(Edges::vh(t.gap_sm, t.margin))
                            .with_justify(Justify::Center),
                        |ui| {
                            toast(ui, msg);
                        },
                    );
                }

                bottom_nav(
                    ui,
                    &[
                        (IconId::Book, "Home", StarterAction::SelectTab(0)),
                        (IconId::Settings, "Settings", StarterAction::SelectTab(1)),
                    ],
                    self.active_tab,
                );
            });

            if self.show_frontlight {
                modal_backdrop(ui, Some(StarterAction::ToggleFrontlightPanel), |ui| {
                    ui.vstack(
                        LayoutStyle::fill_width()
                            .with_padding(Edges::all(t.margin))
                            .with_align(Align::Center),
                        |ui| {
                            frontlight_panel(
                                ui,
                                self.brightness,
                                self.warmth,
                                self.supports_warmth,
                                StarterAction::SetBrightness,
                                StarterAction::SetWarmth,
                                StarterAction::SetFrontlightPreset,
                                Some(StarterAction::ToggleFrontlightPanel),
                            );
                        },
                    );
                });
            }
        });
    }
}

fn record_hot_pages(data_dir: &Path) {
    let hot_pages_path = data_dir.join("hot-pages.v1");
    let _ = record_current_exe(&hot_pages_path, None, &RecordConfig::default());
}

fn run_headless(opts: &CliOptions, font_bundle: &SharedFontBundle) -> io::Result<()> {
    let rotation = if opts.landscape {
        Rotation::Deg90
    } else {
        Rotation::Deg0
    };
    let backend = HeadlessBackend::new_for_profile(opts.profile, rotation, false);
    let theme =
        ThemeMetrics::for_profile_oriented(opts.profile, opts.landscape, opts.dark_mode);
    let app = StarterApp::new(opts.dark_mode, opts.profile.has_warmth());
    let fonts = font_bundle.build_registry(None);
    let mut runtime = EinkRuntime::new(app, backend, theme).with_fonts(fonts);
    let _ = runtime.render_frame(RefreshIntent::FastFirstScreen { fast_text: true })?;
    record_hot_pages(&opts.data_dir);
    let _ = font_bundle.save_warm_cache(runtime.fonts(), 512);
    Ok(())
}

#[cfg(target_os = "linux")]
fn run_native_kindle(opts: &CliOptions, font_bundle: &SharedFontBundle) -> io::Result<()> {
    let run_cfg = KindleRunConfig {
        dark_surface: opts.dark_mode,
        ..KindleRunConfig::default()
    };
    let mut hw = open_hardware_with_supervisor(&run_cfg)?;
    let obs = hw.backend.observation();
    let initial_rotation = hw
        .initial_hello
        .as_ref()
        .filter(|m| m.has_snapshot())
        .map(|m| Rotation::from_fb_rotate(u32::from(m.fb_rotate())))
        .unwrap_or_else(|| Rotation::from_fb_rotate(obs.rotation));
    let landscape = matches!(initial_rotation, Rotation::Deg90 | Rotation::Deg270);
    let theme = ThemeMetrics::for_profile_oriented(hw.profile, landscape, opts.dark_mode);
    let app = StarterApp::new(opts.dark_mode, hw.profile.has_warmth());
    let fonts = font_bundle.build_registry(None);
    let runtime = EinkRuntime::new(app, hw.backend, theme)
        .with_fonts(fonts)
        .with_refresh_policy(run_cfg.refresh_policy);

    let mut core = EventLoopCore::new(runtime)?
        .with_initial_refresh_intent(RefreshIntent::FastFirstScreen { fast_text: true });

    if hw.profile.has_frontlight()
        && let Some(sysfs_fl) = SysfsFrontlightBackend::discover()
    {
        let sys_caps = sysfs_fl.capabilities();
        let caps = LightCapabilities {
            brightness: hw.profile.has_frontlight() && sys_caps.brightness,
            warmth: hw.profile.has_warmth() && sys_caps.warmth,
        };
        if let Ok(mut fl) = FrontlightControl::with_worker(caps, Arc::new(sysfs_fl)) {
            let _ = fl.request_query();
            core = core.with_frontlight(fl);
        }
    }

    if let Some(hello) = &hw.initial_hello
        && let Some(reply) = core.handle_supervisor_message(hello)?
        && let Some(sup) = &hw.supervisor
    {
        sup.send(&reply)?;
    }

    let worker = Arc::new(BackgroundWorker::spawn_default(core.proxy())?);
    core.runtime_mut().app_mut().attach_worker(worker);
    core.timers_mut().schedule_after(
        TOAST_TIMER_ID + 1,
        Duration::from_millis(50),
        StarterAction::RecordStartupHotPages(opts.data_dir.clone()),
    );

    let loop_res = run_kindle_event_loop_with_stylus(
        &mut core,
        hw.touch.as_mut(),
        hw.stylus.as_mut(),
        hw.supervisor.as_ref(),
    );
    let _ = font_bundle.save_warm_cache(core.runtime().fonts(), 512);
    loop_res
}

fn main() -> io::Result<()> {
    let opts = match parse_cli_args() {
        Ok(opts) => opts,
        Err(msg) => {
            eprintln!("error: {msg}");
            print_usage();
            std::process::exit(2);
        }
    };
    if opts.show_help {
        print_usage();
        return Ok(());
    }

    let _ = std::fs::create_dir_all(&opts.data_dir);
    let _diag_guard = kindle_diag::init_app_diagnostics(
        &opts.data_dir,
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        "dev",
    );
    let font_bundle = SharedFontBundle::load_from_shared_store(
        &opts.data_dir,
        DEFAULT_SANS_STEM,
        DEFAULT_SERIF_STEM,
        None,
        None,
    );

    if let Some(bind_addr) = &opts.preview_addr {
        let preview_cfg = PreviewConfig {
            bind_addr: bind_addr.clone(),
            initial_profile: opts.profile,
            initial_dark_mode: opts.dark_mode,
            initial_landscape: opts.landscape,
        };
        let app = StarterApp::new(opts.dark_mode, opts.profile.has_warmth());
        let fonts = font_bundle.build_registry(None);
        serve_preview(app, fonts, preview_cfg)
    } else if opts.headless {
        run_headless(&opts, &font_bundle)
    } else {
        #[cfg(target_os = "linux")]
        {
            run_native_kindle(&opts, &font_bundle)
        }
        #[cfg(not(target_os = "linux"))]
        {
            run_headless(&opts, &font_bundle)
        }
    }
}
