//! Standalone zero-Slint Kindle E-ink UI demo & benchmark binary.
//!
//! Exercises the full Kindle reading lifecycle:
//!   1. Shelf (PageHeader + CoverCard grid + PageBar)
//!   2. Reader (full-screen PhotoRaw page)
//!   3. Chrome Toggle ON (ReaderHeader + ReaderToolbar overlay)
//!   4. Chrome Toggle OFF (clean reader restoration)
//!   5. Page Turn (SwipeDirection::Left hardware page-turn intent)
//!
//! CLI flags:
//!   `--font <path>`         Optional OTF/TTF font loaded via mmap + skrifa
//!   `--profile ksc|kpw6`    Target device profile (default: `ksc`)
//!   `--out-png <dir>`       Optional directory to export 8-bit grayscale PNGs
//!   `--iterations <n>`      Number of benchmark cycles (default: 5)

use std::env;
use std::path::PathBuf;
use std::process;
use std::time::Instant;

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::font::FontRegistry;
use kindle_eink_ui::headless::HeadlessBackend;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::runtime::{AppContext, EinkApp, EinkRuntime};
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, RefreshIntent, Size,
    SurfaceClass,
};
use kindle_eink_ui::widgets::{cover_card, page_bar, page_header, reader_header, reader_toolbar};
use kindle_hw::profile::DeviceProfile;
use kindle_hw::refresh::SwipeDirection;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Screen {
    Shelf,
    Reader,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DemoAction {
    OpenBook(usize),
    BackToShelf,
    ToggleChrome,
    NextPage,
    PrevPage,
    ToggleBookmark,
    Noop,
}

struct DemoApp {
    screen: Screen,
    selected_book: usize,
    chrome_visible: bool,
    bookmarked: bool,
    page_index: usize,
    total_pages: usize,
    covers: Vec<GrayImageRef>,
    reader_pages: Vec<GrayImageRef>,
}

impl DemoApp {
    fn new(phys_w: u32, phys_h: u32) -> Self {
        let covers = (0..6)
            .map(|idx| make_cover_art(240, 340, (idx as u8) + 1))
            .collect();
        let reader_pages = (0..4)
            .map(|idx| make_reader_page(phys_w, phys_h, (idx as u8) + 1))
            .collect();
        Self {
            screen: Screen::Shelf,
            selected_book: 0,
            chrome_visible: false,
            bookmarked: false,
            page_index: 0,
            total_pages: 4,
            covers,
            reader_pages,
        }
    }
}

impl EinkApp for DemoApp {
    type Action = DemoAction;

    fn update(&mut self, action: Self::Action, ctx: &mut AppContext<Self::Action>) {
        match action {
            DemoAction::OpenBook(idx) => {
                self.selected_book = idx;
                self.screen = Screen::Reader;
                self.chrome_visible = false;
                self.page_index = 0;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::BackToShelf => {
                self.screen = Screen::Shelf;
                self.chrome_visible = false;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::ToggleChrome => {
                self.chrome_visible = !self.chrome_visible;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::NextPage => {
                self.page_index = (self.page_index + 1) % self.total_pages;
                ctx.request_refresh(RefreshIntent::PageTurn {
                    swipe: Some(SwipeDirection::Left),
                });
            }
            DemoAction::PrevPage => {
                self.page_index = (self.page_index + self.total_pages - 1) % self.total_pages;
                ctx.request_refresh(RefreshIntent::PageTurn {
                    swipe: Some(SwipeDirection::Right),
                });
            }
            DemoAction::ToggleBookmark => {
                self.bookmarked = !self.bookmarked;
                ctx.request_refresh(RefreshIntent::UiNormal);
            }
            DemoAction::Noop => {}
        }
    }

    fn view(&self, ui: &mut Ui<'_, Self::Action>) {
        let t = *ui.theme();
        match self.screen {
            Screen::Shelf => {
                let cols = if t.scribe { 3 } else { 2 };
                ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                    page_header(
                        ui,
                        "Kindle Library",
                        Some((IconId::Menu, DemoAction::Noop)),
                        Some((IconId::Search, DemoAction::Noop)),
                    );
                    ui.grid(
                        cols,
                        LayoutStyle::fill()
                            .with_padding(Edges::all(t.margin))
                            .with_gap(t.gap_md),
                        |ui| {
                            let titles = [
                                "Three-Body Problem",
                                "Dune",
                                "Vagabond Vol. 1",
                                "Foundation",
                                "Kaguya-sama",
                                "Kindle E-Ink Guide",
                            ];
                            for (idx, title) in titles.iter().enumerate() {
                                let cover = self.covers.get(idx).cloned();
                                let prog = format!("{}%", (idx + 1) * 14);
                                cover_card(
                                    ui,
                                    title,
                                    Some("Offline Edition"),
                                    cover,
                                    Some(&prog),
                                    DemoAction::OpenBook(idx),
                                );
                            }
                        },
                    );
                    page_bar(ui, 1, 3, None, Some(DemoAction::Noop));
                });
            }
            Screen::Reader => {
                let page_img = self.reader_pages[self.page_index % self.reader_pages.len()].clone();
                let book_title = format!("Book #{}: Native E-Ink", self.selected_book + 1);
                let page_label = format!("{} / {}", self.page_index + 1, self.total_pages);
                let ratio = (self.page_index + 1) as f32 / (self.total_pages as f32);

                ui.zstack(LayoutStyle::fill(), |ui| {
                    ui.image(page_img, ImageFit::Stretch, LayoutStyle::fill());
                    if self.chrome_visible {
                        ui.vstack(
                            LayoutStyle::fill().with_justify(Justify::SpaceBetween),
                            |ui| {
                                reader_header(
                                    ui,
                                    &book_title,
                                    Some(&page_label),
                                    DemoAction::BackToShelf,
                                    Some((self.bookmarked, DemoAction::ToggleBookmark)),
                                    Some(DemoAction::Noop),
                                );
                                ui.spacer(Size::Fixed(1), Size::Flex(1));
                                reader_toolbar(
                                    ui,
                                    &[
                                        (IconId::Toc, "TOC", false, DemoAction::Noop),
                                        (IconId::Prev, "Prev", false, DemoAction::PrevPage),
                                        (IconId::Next, "Next", false, DemoAction::NextPage),
                                        (IconId::Light, "Light", false, DemoAction::Noop),
                                        (IconId::Settings, "Aa", false, DemoAction::Noop),
                                    ],
                                    ratio,
                                    &page_label,
                                );
                            },
                        );
                    }
                });
            }
        }
    }
}

fn make_cover_art(w: u32, h: u32, seed: u8) -> GrayImageRef {
    let mut buf = vec![0u8; (w as usize) * (h as usize)];
    for y in 0..h {
        let row = (y as usize) * (w as usize);
        for x in 0..w {
            let stripe = ((x / 16 + y / 16 + u32::from(seed) * 3) % 8) as u8;
            let border = x < 8 || y < 8 || x + 8 >= w || y + 8 >= h;
            buf[row + (x as usize)] = if border {
                48
            } else {
                90 + stripe * 20
            };
        }
    }
    GrayImageRef::from_vec(buf, w, h, u64::from(seed), SurfaceClass::PhotoRaw)
}

fn make_reader_page(w: u32, h: u32, seed: u8) -> GrayImageRef {
    let mut buf = vec![245u8; (w as usize) * (h as usize)];
    let margin = w / 12;
    let panel_h = (h - margin * 3) / 2;
    for y in 0..h {
        let row = (y as usize) * (w as usize);
        for x in 0..w {
            let in_top = x >= margin && x < w - margin && y >= margin && y < margin + panel_h;
            let in_bot = x >= margin
                && x < w - margin
                && y >= margin * 2 + panel_h
                && y < margin * 2 + panel_h * 2;
            if in_top || in_bot {
                let tone = 80 + (((x / 12 + y / 12 + u32::from(seed) * 19) * 17) % 140) as u8;
                buf[row + (x as usize)] = tone;
            }
        }
    }
    GrayImageRef::from_vec(buf, w, h, u64::from(seed) + 100, SurfaceClass::PhotoRaw)
}

struct CliArgs {
    font_path: Option<PathBuf>,
    profile: DeviceProfile,
    out_png_dir: Option<PathBuf>,
    iterations: usize,
}

fn parse_args() -> CliArgs {
    let mut args = env::args().skip(1);
    let mut font_path = None;
    let mut profile = DeviceProfile::Scribe;
    let mut out_png_dir = None;
    let mut iterations = 5usize;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--font" => {
                font_path = args.next().map(PathBuf::from);
            }
            "--profile" => {
                let raw = args.next().unwrap_or_default();
                profile = match raw.to_ascii_lowercase().as_str() {
                    "ksc" | "scribe" => DeviceProfile::Scribe,
                    "kpw6" | "pw6" | "paperwhite6" => DeviceProfile::Paperwhite6,
                    other => {
                        eprintln!("Unknown profile '{other}' (expected 'ksc' or 'kpw6')");
                        process::exit(2);
                    }
                };
            }
            "--out-png" => {
                out_png_dir = args.next().map(PathBuf::from);
            }
            "--iterations" => {
                if let Some(val) = args.next()
                    && let Ok(n) = val.parse::<usize>()
                {
                    iterations = n.max(1);
                }
            }
            "--help" | "-h" => {
                println!(
                    "Usage: eink_bench_demo [--font <path>] [--profile ksc|kpw6] [--out-png <dir>] [--iterations <n>]"
                );
                process::exit(0);
            }
            other => {
                eprintln!("Unknown argument: {other}");
                process::exit(2);
            }
        }
    }

    CliArgs {
        font_path,
        profile,
        out_png_dir,
        iterations,
    }
}

fn main() {
    let cli = parse_args();
    let backend = match cli.profile {
        DeviceProfile::Scribe => HeadlessBackend::new_ksc(),
        DeviceProfile::Paperwhite6 => HeadlessBackend::new_kpw6(),
        other => HeadlessBackend::new_for_profile(
            other,
            kindle_eink_ui::surface::Rotation::Deg0,
            false,
        ),
    };
    let theme = ThemeMetrics::for_profile(cli.profile, false);
    let (phys_w, phys_h) = cli.profile.native_framebuffer_size();

    let mut fonts = FontRegistry::new_fallback();
    if let Some(ref font_path) = cli.font_path {
        #[cfg(feature = "skrifa-font")]
        {
            if let Err(err) = fonts.load_sans_file(font_path) {
                eprintln!("Failed to load font {}: {err}", font_path.display());
                process::exit(1);
            }
        }
        #[cfg(not(feature = "skrifa-font"))]
        {
            eprintln!(
                "Warning: skrifa-font feature disabled; ignoring --font {}",
                font_path.display()
            );
        }
    }

    let app = DemoApp::new(phys_w, phys_h);
    let mut rt = EinkRuntime::new(app, backend, theme).with_fonts(fonts);

    // Warm pass + optional PNG capture of every workflow stage.
    let t_shelf = Instant::now();
    let p_shelf = rt.render_frame(RefreshIntent::Auto).expect("render shelf");
    let dt_shelf = t_shelf.elapsed();
    if let Some(ref dir) = cli.out_png_dir {
        rt.backend()
            .write_png(dir.join("01_shelf.png"))
            .expect("write shelf png");
    }

    let t_reader = Instant::now();
    let p_reader = rt.dispatch(DemoAction::OpenBook(0)).expect("open book");
    let dt_reader = t_reader.elapsed();
    if let Some(ref dir) = cli.out_png_dir {
        rt.backend()
            .write_png(dir.join("02_reader.png"))
            .expect("write reader png");
    }

    let t_chrome_on = Instant::now();
    let p_chrome_on = rt.dispatch(DemoAction::ToggleChrome).expect("chrome on");
    let dt_chrome_on = t_chrome_on.elapsed();
    if let Some(ref dir) = cli.out_png_dir {
        rt.backend()
            .write_png(dir.join("03_chrome_on.png"))
            .expect("write chrome_on png");
    }

    let t_chrome_off = Instant::now();
    let p_chrome_off = rt.dispatch(DemoAction::ToggleChrome).expect("chrome off");
    let dt_chrome_off = t_chrome_off.elapsed();
    if let Some(ref dir) = cli.out_png_dir {
        rt.backend()
            .write_png(dir.join("04_chrome_off.png"))
            .expect("write chrome_off png");
    }

    let t_turn = Instant::now();
    let p_turn = rt.dispatch(DemoAction::NextPage).expect("page turn");
    let dt_turn = t_turn.elapsed();
    if let Some(ref dir) = cli.out_png_dir {
        rt.backend()
            .write_png(dir.join("05_page_turn.png"))
            .expect("write page_turn png");
    }

    // Benchmark steady-state iterations (Chrome Toggle + Page Turn).
    let mut total_chrome_us = 0u128;
    let mut total_turn_us = 0u128;
    for _ in 0..cli.iterations {
        let s1 = Instant::now();
        let _ = rt.dispatch(DemoAction::ToggleChrome).expect("bench chrome on");
        let _ = rt.dispatch(DemoAction::ToggleChrome).expect("bench chrome off");
        total_chrome_us += s1.elapsed().as_micros();

        let s2 = Instant::now();
        let _ = rt.dispatch(DemoAction::NextPage).expect("bench page turn");
        total_turn_us += s2.elapsed().as_micros();
    }

    rt.backend().assert_du_updates_strictly_binary();

    println!("Profile: {} ({}x{} physical)", cli.profile.name(), phys_w, phys_h);
    println!(
        "  01_shelf:      {:6} us | rects={} | dirty={:5.1}% | {:?}",
        dt_shelf.as_micros(),
        p_shelf.rect_count,
        p_shelf.dirty_ratio(phys_w, phys_h) * 100.0,
        p_shelf.waveform
    );
    println!(
        "  02_reader:     {:6} us | rects={} | dirty={:5.1}% | {:?}",
        dt_reader.as_micros(),
        p_reader.rect_count,
        p_reader.dirty_ratio(phys_w, phys_h) * 100.0,
        p_reader.waveform
    );
    println!(
        "  03_chrome_on:  {:6} us | rects={} | dirty={:5.1}% | {:?}",
        dt_chrome_on.as_micros(),
        p_chrome_on.rect_count,
        p_chrome_on.dirty_ratio(phys_w, phys_h) * 100.0,
        p_chrome_on.waveform
    );
    println!(
        "  04_chrome_off: {:6} us | rects={} | dirty={:5.1}% | {:?}",
        dt_chrome_off.as_micros(),
        p_chrome_off.rect_count,
        p_chrome_off.dirty_ratio(phys_w, phys_h) * 100.0,
        p_chrome_off.waveform
    );
    println!(
        "  05_page_turn:  {:6} us | rects={} | dirty={:5.1}% | {:?}",
        dt_turn.as_micros(),
        p_turn.rect_count,
        p_turn.dirty_ratio(phys_w, phys_h) * 100.0,
        p_turn.waveform
    );
    println!(
        "Steady-state avg ({} iters): chrome_toggle_pair={} us, page_turn={} us, atlas_bytes={}",
        cli.iterations,
        total_chrome_us / (cli.iterations as u128),
        total_turn_us / (cli.iterations as u128),
        rt.fonts().atlas().total_bytes()
    );
}
