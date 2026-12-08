//! Zero-external-dependency release benchmark harness for `kindle-dev-kit`
//! startup (first-screen display) and reader page-turn hot paths.
//!
//! Run via `scripts/bench.sh` or directly with:
//! `cargo run --release -p kindle-bench [--features c-neon] -- [OPTIONS]`

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use kindle_fonts::ranges_cover_text;
use kindle_hot_pages::{FileStamp, HotRun, decode, encode};
use kindle_hw::dithering::software_gray_row;
use kindle_hw::epdc::{GrayMode, all_binary_bytes, convert_rgb_scanline_to_gray};
use kindle_imaging::blend::blend_gray8_slice;
use kindle_imaging::grayscale::{
    luma_a8_to_gray_with_cancel, rgb8_to_gray_with_cancel, rgba8_to_gray_with_cancel,
};
use kindle_imaging::resize::{ResizeFilter, resize_gray};
use kindle_imaging::spatial_dither::{
    BAYER8_THRESHOLDS, SpatialDither, apply_spatial_dither, quantize_row_with_thresholds,
};
use kindle_imaging::triangle_q15::{
    SourceRect, resize_gray_triangle_q15, using_c_neon_kernels,
};
use kindle_local_import::split_txt_chapters;
use kindle_text_layout::{
    CachedGlyphMeasurer, EstimateMeasurer, GlyphMeasurer, LayoutConfig, Paginator, paginate,
};

const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Category {
    PageTurn,
    Startup,
}

impl Category {
    const fn as_str(self) -> &'static str {
        match self {
            Self::PageTurn => "page_turn",
            Self::Startup => "startup",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct BenchResult {
    name: String,
    category: &'static str,
    median_ms: f64,
    min_ms: f64,
    p95_ms: f64,
    avg_ms: f64,
    iters: usize,
}

#[derive(Clone, Debug, Default)]
struct CliOptions {
    json: bool,
    quick: bool,
    filter: Option<String>,
    out_path: Option<PathBuf>,
    compare_path: Option<PathBuf>,
    fail_regression_pct: Option<f64>,
    iters_override: Option<usize>,
    warmup_override: Option<usize>,
    help: bool,
}

fn usage() -> &'static str {
    "Usage: kindle-bench [OPTIONS]\n\
     \n\
     Options:\n\
       --json                     Print machine-readable JSON to stdout\n\
       --out <PATH>               Write JSON results snapshot to PATH\n\
       --compare <BASELINE.json>  Compare medians against a saved JSON snapshot\n\
       --fail-regression-pct <N>  Exit 2 if any compared benchmark slows by > N%\n\
       --filter <SUBSTR>          Run only benchmarks whose name/category matches SUBSTR\n\
       --quick                    Reduced sizes/iterations for fast smoke verification\n\
       --iters <N>                Override measured iteration count for all benchmarks\n\
       --warmup <N>               Override warmup iteration count for all benchmarks\n\
       -h, --help                 Show this help text"
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => opts.json = true,
            "--quick" => opts.quick = true,
            "-h" | "--help" => opts.help = true,
            "--filter" => {
                opts.filter = Some(iter.next().ok_or("--filter requires a value")?);
            }
            "--out" => {
                opts.out_path = Some(PathBuf::from(iter.next().ok_or("--out requires a path")?));
            }
            "--compare" => {
                opts.compare_path =
                    Some(PathBuf::from(iter.next().ok_or("--compare requires a path")?));
            }
            "--fail-regression-pct" => {
                let raw = iter
                    .next()
                    .ok_or("--fail-regression-pct requires a number")?;
                let pct: f64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --fail-regression-pct: {raw}"))?;
                if !pct.is_finite() || pct < 0.0 {
                    return Err(format!(
                        "--fail-regression-pct must be a non-negative finite number: {raw}"
                    ));
                }
                opts.fail_regression_pct = Some(pct);
            }
            "--iters" => {
                let raw = iter.next().ok_or("--iters requires a positive integer")?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --iters: {raw}"))?;
                if n == 0 {
                    return Err("--iters must be >= 1".to_string());
                }
                opts.iters_override = Some(n);
            }
            "--warmup" => {
                let raw = iter.next().ok_or("--warmup requires an integer")?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --warmup: {raw}"))?;
                opts.warmup_override = Some(n);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if opts.fail_regression_pct.is_some() && opts.compare_path.is_none() {
        return Err("--fail-regression-pct requires --compare <BASELINE.json>".to_string());
    }
    Ok(opts)
}

struct Runner<'a> {
    opts: &'a CliOptions,
    results: Vec<BenchResult>,
}

impl<'a> Runner<'a> {
    fn new(opts: &'a CliOptions) -> Self {
        Self {
            opts,
            results: Vec::new(),
        }
    }

    fn matches(&self, category: Category, name: &str) -> bool {
        match self.opts.filter.as_deref() {
            None => true,
            Some(pat) => name.contains(pat) || category.as_str().contains(pat),
        }
    }

    fn run<R>(
        &mut self,
        category: Category,
        name: &str,
        default_warmup: usize,
        default_iters: usize,
        mut f: impl FnMut() -> R,
    ) {
        if !self.matches(category, name) {
            return;
        }
        let warmup = self
            .opts
            .warmup_override
            .unwrap_or(if self.opts.quick { 1 } else { default_warmup });
        let iters = self
            .opts
            .iters_override
            .unwrap_or(if self.opts.quick { 2 } else { default_iters });

        for _ in 0..warmup {
            black_box(f());
        }
        let mut samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = Instant::now();
            black_box(f());
            samples.push(t0.elapsed());
        }
        samples.sort();
        let median = samples[iters / 2];
        let min = samples[0];
        let p95_idx = ((iters - 1) * 95) / 100;
        let p95 = samples[p95_idx];
        let total: Duration = samples.iter().copied().sum();
        let avg = total / (iters as u32);

        self.results.push(BenchResult {
            name: name.to_string(),
            category: category.as_str(),
            median_ms: median.as_secs_f64() * 1e3,
            min_ms: min.as_secs_f64() * 1e3,
            p95_ms: p95.as_secs_f64() * 1e3,
            avg_ms: avg.as_secs_f64() * 1e3,
            iters,
        });
    }
}

/// Simulates a TrueType/OpenType cmap binary search + hmtx advance lookup
/// (comparable to `skrifa`/`ttf-parser` per-character glyph metric queries).
struct SimulatedFontMeasurer {
    cmap: Vec<(u32, u16)>,
    hmtx: Vec<u16>,
    units_per_em: f32,
}

impl SimulatedFontMeasurer {
    fn new() -> Self {
        let mut cmap = Vec::with_capacity(4096);
        let mut hmtx = Vec::with_capacity(4096);
        let mut push_entry = |cp: u32, adv_units: u16| {
            let gid = hmtx.len() as u16;
            cmap.push((cp, gid));
            hmtx.push(adv_units);
        };
        for cp in 0x20u32..=0x7E {
            let adv = match char::from_u32(cp).unwrap() {
                ' ' => 280,
                'i' | 'l' | 'I' | '.' | ',' | '!' | ':' | ';' | '\'' | '|' => 300,
                'm' | 'w' | 'M' | 'W' => 780,
                'A'..='Z' => 620,
                '0'..='9' => 540,
                _ => 500,
            };
            push_entry(cp, adv);
        }
        // Populate a realistic sorted table covering common punctuation & CJK.
        for cp in [0x2014u32, 0x2018, 0x2019, 0x201C, 0x201D, 0x2026, 0x3000, 0x3001, 0x3002, 0xFF01, 0xFF08, 0xFF09, 0xFF0C, 0xFF1A, 0xFF1B, 0xFF1F] {
            push_entry(cp, 1000);
        }
        for i in 0..3800u32 {
            let cp = 0x4E00 + i * 5;
            push_entry(cp, 1000);
        }
        cmap.sort_unstable_by_key(|&(cp, _)| cp);
        Self {
            cmap,
            hmtx,
            units_per_em: 1000.0,
        }
    }
}

impl GlyphMeasurer for SimulatedFontMeasurer {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        let cp = ch as u32;
        match self.cmap.binary_search_by_key(&cp, |&(code, _)| code) {
            Ok(idx) => {
                let gid = self.cmap[idx].1 as usize;
                (self.hmtx[gid] as f32 / self.units_per_em) * font_size
            }
            Err(_) => EstimateMeasurer.advance(ch, font_size),
        }
    }
}

fn build_synthetic_chinese_novel(num_chapters: usize, paras_per_chapter: usize, para: &str) -> String {
    let estimated_bytes = num_chapters * (24 + paras_per_chapter * para.len());
    let mut novel = String::with_capacity(estimated_bytes);
    novel.push_str("这是一段用于测试本地 TXT 导入与章节切分性能的序言简介。\n");
    for ch in 1..=num_chapters {
        let _ = writeln!(novel, "第{ch}章 秋风书房夜读");
        for _ in 0..paras_per_chapter {
            novel.push_str(para);
        }
    }
    novel
}

fn run_suite(opts: &CliOptions) -> Vec<BenchResult> {
    let mut runner = Runner::new(opts);

    // Quick mode scales linear dimensions by 1/8 (64x fewer pixels) for fast CI smoke tests.
    let div = if opts.quick { 8usize } else { 1usize };

    // 1. Grayscale conversion (comic source 1600x2400 = 3.84 MP)
    let w_src = 1600 / div;
    let h_src = 2400 / div;
    let px_src = w_src * h_src;
    let rgb: Vec<u8> = (0..px_src * 3)
        .map(|i| ((i * 73 + 19) & 0xff) as u8)
        .collect();
    let rgba: Vec<u8> = (0..px_src * 4)
        .map(|i| ((i * 73 + 19) & 0xff) as u8)
        .collect();
    let lumaa: Vec<u8> = (0..px_src * 2)
        .map(|i| ((i * 73 + 19) & 0xff) as u8)
        .collect();

    runner.run(Category::PageTurn, "grayscale::rgb8_to_gray", 2, 10, || {
        rgb8_to_gray_with_cancel(&rgb, px_src, || Ok::<(), ()>(())).unwrap()
    });
    runner.run(Category::PageTurn, "grayscale::rgba8_to_gray", 2, 10, || {
        rgba8_to_gray_with_cancel(&rgba, px_src, || Ok::<(), ()>(())).unwrap()
    });
    runner.run(Category::PageTurn, "grayscale::luma_a8_to_gray", 2, 10, || {
        luma_a8_to_gray_with_cancel(&lumaa, px_src, || Ok::<(), ()>(())).unwrap()
    });

    // 2. Image resizing (KSC 1860x2480 and KPW6 1264x1680)
    let ksc_w = 1860 / div;
    let ksc_h = 2480 / div;
    let kpw_w = 1264 / div;
    let kpw_h = 1680 / div;
    let hi_w = 2400 / div;
    let hi_h = 3600 / div;

    let gray_1600: Vec<u8> = (0..w_src * h_src)
        .map(|i| ((i * 37 + 11) & 0xff) as u8)
        .collect();
    let gray_2400: Vec<u8> = (0..hi_w * hi_h)
        .map(|i| ((i * 37 + 11) & 0xff) as u8)
        .collect();

    runner.run(
        Category::PageTurn,
        "resize::triangle_f32_kpw6_down",
        1,
        5,
        || {
            resize_gray(
                &gray_1600,
                w_src as u32,
                h_src as u32,
                kpw_w as u32,
                kpw_h as u32,
                ResizeFilter::Triangle,
            )
            .unwrap()
        },
    );
    runner.run(
        Category::PageTurn,
        "resize::lanczos3_f32_kpw6_down",
        1,
        5,
        || {
            resize_gray(
                &gray_1600,
                w_src as u32,
                h_src as u32,
                kpw_w as u32,
                kpw_h as u32,
                ResizeFilter::Lanczos3,
            )
            .unwrap()
        },
    );
    runner.run(
        Category::PageTurn,
        "resize::triangle_q15_kpw6_down",
        2,
        10,
        || {
            resize_gray_triangle_q15(
                &gray_1600,
                w_src as u32,
                h_src as u32,
                SourceRect::full(w_src as u32, h_src as u32),
                kpw_w as u32,
                kpw_h as u32,
            )
            .unwrap()
        },
    );
    runner.run(
        Category::PageTurn,
        "resize::triangle_q15_ksc_up",
        2,
        10,
        || {
            resize_gray_triangle_q15(
                &gray_1600,
                w_src as u32,
                h_src as u32,
                SourceRect::full(w_src as u32, h_src as u32),
                ksc_w as u32,
                ksc_h as u32,
            )
            .unwrap()
        },
    );
    runner.run(
        Category::PageTurn,
        "resize::triangle_q15_ksc_down",
        2,
        8,
        || {
            resize_gray_triangle_q15(
                &gray_2400,
                hi_w as u32,
                hi_h as u32,
                SourceRect::full(hi_w as u32, hi_h as u32),
                ksc_w as u32,
                ksc_h as u32,
            )
            .unwrap()
        },
    );

    // 3. Spatial dithering (KSC 1860x2480 & KPW6 1264x1680)
    let ksc_src: Vec<u8> = (0..ksc_w * ksc_h)
        .map(|i| ((i * 53 + 7) & 0xff) as u8)
        .collect();
    let mut ksc_buf = ksc_src.clone();
    let mut ksc_dst = vec![0u8; ksc_w * ksc_h];
    let kpw_src: Vec<u8> = (0..kpw_w * kpw_h)
        .map(|i| ((i * 53 + 7) & 0xff) as u8)
        .collect();
    let mut kpw_dst = vec![0u8; kpw_w * kpw_h];

    runner.run(Category::PageTurn, "dither::apply_off_ksc", 2, 10, || {
        ksc_buf.copy_from_slice(&ksc_src);
        apply_spatial_dither(&mut ksc_buf, ksc_w, ksc_h, SpatialDither::Off).unwrap();
    });
    runner.run(Category::Startup, "blend::gray8_slice_ksc", 2, 10, || {
        ksc_buf.copy_from_slice(&ksc_src);
        blend_gray8_slice(&mut ksc_buf, 173, 42);
    });
    runner.run(
        Category::PageTurn,
        "dither::quantize_16lane_off_ksc",
        2,
        10,
        || {
            let thresh = [9u8; 16];
            let mut dark = 0u64;
            for (sr, dr) in ksc_src
                .chunks_exact(ksc_w)
                .zip(ksc_dst.chunks_exact_mut(ksc_w))
            {
                dark += quantize_row_with_thresholds(sr, dr, &thresh);
            }
            dark
        },
    );
    runner.run(Category::PageTurn, "dither::apply_bayer8_ksc", 2, 10, || {
        ksc_buf.copy_from_slice(&ksc_src);
        apply_spatial_dither(&mut ksc_buf, ksc_w, ksc_h, SpatialDither::Bayer8).unwrap();
    });
    runner.run(
        Category::PageTurn,
        "dither::quantize_16lane_bayer8_ksc",
        2,
        10,
        || {
            let mut dark = 0u64;
            for (y, (sr, dr)) in ksc_src
                .chunks_exact(ksc_w)
                .zip(ksc_dst.chunks_exact_mut(ksc_w))
                .enumerate()
            {
                let row_phase = (y & 7) * 8;
                let mut t16 = [0u8; 16];
                for i in 0..8 {
                    t16[i] = BAYER8_THRESHOLDS[row_phase + i];
                    t16[i + 8] = t16[i];
                }
                dark += quantize_row_with_thresholds(sr, dr, &t16);
            }
            dark
        },
    );
    runner.run(
        Category::PageTurn,
        "dither::apply_floyd_steinberg_ksc",
        1,
        5,
        || {
            ksc_buf.copy_from_slice(&ksc_src);
            apply_spatial_dither(&mut ksc_buf, ksc_w, ksc_h, SpatialDither::FloydSteinberg)
                .unwrap();
        },
    );
    runner.run(
        Category::PageTurn,
        "dither::hw_software_gray_kpw6",
        2,
        10,
        || {
            for y in 0..kpw_h {
                let s = &kpw_src[y * kpw_w..(y + 1) * kpw_w];
                let d = &mut kpw_dst[y * kpw_w..(y + 1) * kpw_w];
                software_gray_row(d, s, 0, y, false);
            }
            kpw_dst[0]
        },
    );
    runner.run(
        Category::PageTurn,
        "dither::hw_software_gray_ksc",
        2,
        10,
        || {
            for y in 0..ksc_h {
                let s = &ksc_src[y * ksc_w..(y + 1) * ksc_w];
                let d = &mut ksc_dst[y * ksc_w..(y + 1) * ksc_w];
                software_gray_row(d, s, 0, y, false);
            }
            ksc_dst[0]
        },
    );

    // 4. Framebuffer scanout / GrayMode (KSC 1860x2480)
    let m_pass = GrayMode {
        dark_mode: false,
        black_and_white: false,
    };
    let m_dark = GrayMode {
        dark_mode: true,
        black_and_white: false,
    };
    let m_bw = GrayMode {
        dark_mode: false,
        black_and_white: true,
    };
    let ksc_rgb: Vec<u8> = (0..ksc_w * ksc_h * 3)
        .map(|i| ((i * 29) & 0xff) as u8)
        .collect();
    let bin_buf: Vec<u8> = (0..ksc_w * ksc_h)
        .map(|i| if i & 1 == 0 { 0x00 } else { 0xff })
        .collect();

    runner.run(
        Category::PageTurn,
        "scanout::gray_span_passthrough_ksc",
        2,
        15,
        || {
            m_pass.transform_gray_span(&mut ksc_dst, &ksc_src);
        },
    );
    runner.run(
        Category::PageTurn,
        "scanout::gray_span_dark_ksc",
        2,
        15,
        || {
            m_dark.transform_gray_span(&mut ksc_dst, &ksc_src);
        },
    );
    runner.run(
        Category::PageTurn,
        "scanout::gray_span_bw_ksc",
        2,
        15,
        || {
            m_bw.transform_gray_span(&mut ksc_dst, &ksc_src);
        },
    );
    runner.run(
        Category::PageTurn,
        "scanout::gray_span_rev_180_dark_ksc",
        2,
        15,
        || {
            for (sr, dr) in ksc_src
                .chunks_exact(ksc_w)
                .zip(ksc_dst.chunks_exact_mut(ksc_w))
            {
                m_dark.transform_gray_span_rev(dr, sr);
            }
        },
    );
    runner.run(
        Category::PageTurn,
        "scanout::convert_rgb_scanline_ksc",
        2,
        10,
        || {
            convert_rgb_scanline_to_gray(&ksc_rgb, &mut ksc_dst, m_pass);
        },
    );
    runner.run(
        Category::PageTurn,
        "scanout::all_binary_bytes_ksc",
        2,
        15,
        || all_binary_bytes(&bin_buf),
    );

    // 5. Text layout & pagination (CJK novel)
    let para = "秋风起时，庭院里的老槐树落下一地枯黄的叶子。书房窗前，他翻开那本泛黄的线装书，纸页间散发着淡淡的墨香与岁月的气息。远处钟声隐约传来，仿佛把整个城市都拉回了三十年前的那个傍晚，一切都安静得只剩下翻页的沙沙声。Chapter 12: The Silent Library (1996).\n";
    let chapter_reps = if opts.quick { 6 } else { 60 };
    let book_reps = if opts.quick { 30 } else { 1500 };
    let chapter_20kb = para.repeat(chapter_reps);
    let book_500kb = para.repeat(book_reps);
    let cfg_ksc = LayoutConfig {
        width: 820.0,
        height: 1120.0,
        font_size: 24.0,
        line_height_multiplier: 1.6,
        paragraph_spacing: 14.0,
        first_line_indent_em: 2.0,
        justify: true,
        ..LayoutConfig::default()
    };

    runner.run(
        Category::Startup,
        "text_layout::paginator_first_page_500kb_ksc",
        5,
        50,
        || {
            let mut p = Paginator::new(&book_500kb, cfg_ksc, &EstimateMeasurer);
            p.next().unwrap()
        },
    );
    runner.run(
        Category::PageTurn,
        "text_layout::paginate_chapter_20kb_ksc",
        3,
        20,
        || paginate(&chapter_20kb, &cfg_ksc, &EstimateMeasurer),
    );
    runner.run(
        Category::PageTurn,
        "text_layout::paginate_book_500kb_ksc",
        2,
        10,
        || paginate(&book_500kb, &cfg_ksc, &EstimateMeasurer),
    );

    let sim_font = SimulatedFontMeasurer::new();
    let cached_font = CachedGlyphMeasurer::new(&sim_font);
    debug_assert_eq!(
        paginate(&chapter_20kb, &cfg_ksc, &sim_font),
        paginate(&chapter_20kb, &cfg_ksc, &cached_font)
    );
    runner.run(
        Category::PageTurn,
        "text_layout::paginate_20kb_uncached_font_ksc",
        3,
        20,
        || paginate(&chapter_20kb, &cfg_ksc, &sim_font),
    );
    runner.run(
        Category::PageTurn,
        "text_layout::paginate_20kb_cached_font_ksc",
        3,
        20,
        || {
            let cached = CachedGlyphMeasurer::new(&sim_font);
            paginate(&chapter_20kb, &cfg_ksc, &cached)
        },
    );

    // Local TXT chapter splitting (~2.5 MB synthetic Chinese novel in full mode)
    let novel_chapters = if opts.quick { 8 } else { 300 };
    let novel_paras_per_ch = if opts.quick { 4 } else { 25 };
    let synthetic_novel =
        build_synthetic_chinese_novel(novel_chapters, novel_paras_per_ch, para);
    runner.run(
        Category::Startup,
        "local_import::split_txt_chapters_2_5mb",
        2,
        10,
        || split_txt_chapters(&synthetic_novel),
    );

    // 6. Startup primitives: font coverage & KHOT0001 decode
    let ranges: Vec<(u32, u32)> = (0..500u32)
        .map(|i| (0x4e00 + i * 20, 0x4e00 + i * 20 + 15))
        .collect();
    let sample_ui = para.repeat(3);
    runner.run(
        Category::Startup,
        "fonts::ranges_cover_text_1kb_500_ranges",
        10,
        100,
        || ranges_cover_text(&ranges, &sample_ui),
    );

    let runs: Vec<HotRun> = (0..512u64)
        .map(|i| HotRun {
            offset: i * 16384,
            len: 8192,
        })
        .collect();
    let stamp = FileStamp {
        size: 16 * 1024 * 1024,
        mtime_sec: 1_700_000_000,
        mtime_nsec: 0,
    };
    let encoded = encode(stamp, 1, &runs);
    runner.run(Category::Startup, "hot_pages::decode_512_runs", 10, 100, || {
        decode(&encoded, Some(&stamp), true).unwrap()
    });

    #[cfg(feature = "codecs")]
    run_codec_benchmarks(&mut runner, w_src, h_src);

    runner.results
}

#[cfg(feature = "codecs")]
fn run_codec_benchmarks(runner: &mut Runner, w: usize, h: usize) {
    use kindle_imaging::rgb8_row_to_gray;
    use std::io::Cursor;

    fn encode_png(
        pixels: &[u8],
        w: u32,
        h: u32,
        color: png::ColorType,
        filter: png::Filter,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(color);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fastest);
            enc.set_filter(filter);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(pixels).unwrap();
        }
        out
    }

    fn decode_png(encoded: &[u8], dst: &mut [u8]) {
        let mut dec = png::Decoder::new(Cursor::new(encoded)).read_info().unwrap();
        let info = dec.next_frame(dst).unwrap();
        assert_eq!(info.buffer_size(), dst.len());
    }

    // Manga-like grayscale & color patterns (smooth gradients + sharp line art)
    let gray: Vec<u8> = (0..w * h)
        .map(|i| {
            let x = i % w;
            let y = i / w;
            if (x % 64 < 3) || (y % 96 < 2) {
                24
            } else {
                ((x.wrapping_mul(3) ^ y.wrapping_mul(5)) & 0x3f) as u8 + 190
            }
        })
        .collect();
    let rgb: Vec<u8> = gray
        .iter()
        .enumerate()
        .flat_map(|(i, &g)| [g, g.wrapping_sub((i & 15) as u8), g.wrapping_add((i & 7) as u8)])
        .collect();
    let rgba: Vec<u8> = rgb
        .chunks_exact(3)
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect();

    let png_gray_sub = encode_png(&gray, w as u32, h as u32, png::ColorType::Grayscale, png::Filter::Sub);
    let png_rgb_paeth = encode_png(&rgb, w as u32, h as u32, png::ColorType::Rgb, png::Filter::Paeth);
    let png_rgb_avg = encode_png(&rgb, w as u32, h as u32, png::ColorType::Rgb, png::Filter::Avg);
    let png_rgba_paeth = encode_png(&rgba, w as u32, h as u32, png::ColorType::Rgba, png::Filter::Paeth);
    let png_rgba_avg = encode_png(&rgba, w as u32, h as u32, png::ColorType::Rgba, png::Filter::Avg);
    let png_rgba_sub = encode_png(&rgba, w as u32, h as u32, png::ColorType::Rgba, png::Filter::Sub);
    let png_rgba_up = encode_png(&rgba, w as u32, h as u32, png::ColorType::Rgba, png::Filter::Up);

    let mut out_gray = vec![0u8; gray.len()];
    let mut out_rgb = vec![0u8; rgb.len()];
    let mut out_rgba = vec![0u8; rgba.len()];

    // Bit-exact self-checks before timing (covers all 7 ARMv7 NEON PNG unfilter kernels)
    decode_png(&png_gray_sub, &mut out_gray);
    assert_eq!(out_gray, gray, "PNG Gray8 Sub mismatch");
    decode_png(&png_rgb_paeth, &mut out_rgb);
    assert_eq!(out_rgb, rgb, "PNG RGB8 Paeth mismatch");
    decode_png(&png_rgb_avg, &mut out_rgb);
    assert_eq!(out_rgb, rgb, "PNG RGB8 Avg mismatch");
    decode_png(&png_rgba_paeth, &mut out_rgba);
    assert_eq!(out_rgba, rgba, "PNG RGBA8 Paeth mismatch");
    decode_png(&png_rgba_avg, &mut out_rgba);
    assert_eq!(out_rgba, rgba, "PNG RGBA8 Avg mismatch");
    decode_png(&png_rgba_sub, &mut out_rgba);
    assert_eq!(out_rgba, rgba, "PNG RGBA8 Sub mismatch");
    decode_png(&png_rgba_up, &mut out_rgba);
    assert_eq!(out_rgba, rgba, "PNG RGBA8 Up mismatch");

    runner.run(Category::PageTurn, "png::decode_gray8_sub_1600x2400", 1, 6, || {
        decode_png(&png_gray_sub, &mut out_gray);
    });
    runner.run(Category::PageTurn, "png::decode_rgb8_paeth_1600x2400", 1, 5, || {
        decode_png(&png_rgb_paeth, &mut out_rgb);
    });
    runner.run(Category::PageTurn, "png::decode_rgb8_avg_1600x2400", 1, 5, || {
        decode_png(&png_rgb_avg, &mut out_rgb);
    });
    runner.run(Category::PageTurn, "png::decode_rgba8_paeth_1600x2400", 1, 5, || {
        decode_png(&png_rgba_paeth, &mut out_rgba);
    });
    runner.run(Category::PageTurn, "png::decode_rgba8_avg_1600x2400", 1, 5, || {
        decode_png(&png_rgba_avg, &mut out_rgba);
    });
    runner.run(Category::PageTurn, "png::decode_rgba8_sub_1600x2400", 1, 5, || {
        decode_png(&png_rgba_sub, &mut out_rgba);
    });
    runner.run(Category::PageTurn, "png::decode_rgba8_up_1600x2400", 1, 5, || {
        decode_png(&png_rgba_up, &mut out_rgba);
    });

    // Lossless WebP (VP8L) 1200x1800 comparison
    let (ww, wh) = (1200usize, 1800usize);
    let webp_rgb_src: Vec<u8> = (0..ww * wh)
        .flat_map(|i| {
            let g = if (i % ww) % 48 < 2 { 20u8 } else { 235u8 };
            [g, g, g]
        })
        .collect();
    let mut vp8l_bytes = Vec::new();
    image_webp::WebPEncoder::new(&mut vp8l_bytes)
        .encode(&webp_rgb_src, ww as u32, wh as u32, image_webp::ColorType::Rgb8)
        .unwrap();
    let mut vp8l_rgb_out = vec![0u8; ww * wh * 3];
    let mut vp8l_gray_from_rgb = vec![0u8; ww * wh];
    {
        let mut dec = image_webp::WebPDecoder::new(Cursor::new(&vp8l_bytes)).unwrap();
        dec.read_image(&mut vp8l_rgb_out).unwrap();
        rgb8_row_to_gray(&mut vp8l_gray_from_rgb, &vp8l_rgb_out);
        let (_, _, direct) = kindle_imaging::decode_webp_direct_luma(
            &vp8l_bytes,
            ww,
            wh,
            ww * wh,
        )
        .unwrap()
        .unwrap();
        assert_eq!(direct, vp8l_gray_from_rgb, "VP8L direct-luma mismatch");
    }
    runner.run(Category::PageTurn, "webp::vp8l_rgb_plus_gray_1200x1800", 1, 5, || {
        let mut dec = image_webp::WebPDecoder::new(Cursor::new(&vp8l_bytes)).unwrap();
        dec.read_image(&mut vp8l_rgb_out).unwrap();
        rgb8_row_to_gray(&mut vp8l_gray_from_rgb, &vp8l_rgb_out);
    });
    runner.run(Category::PageTurn, "webp::vp8l_direct_luma_1200x1800", 1, 5, || {
        kindle_imaging::decode_webp_direct_luma(&vp8l_bytes, ww, wh, ww * wh)
            .unwrap()
            .unwrap()
    });

    // Optional real lossy VP8 WebP file from KINDLE_BENCH_WEBP env var
    if let Ok(path) = std::env::var("KINDLE_BENCH_WEBP") {
        let bytes = std::fs::read(&path).expect("read KINDLE_BENCH_WEBP");
        let (lw, lh) = {
            let dec = image_webp::WebPDecoder::new(Cursor::new(&bytes)).unwrap();
            dec.dimensions()
        };
        let (lw_u, lh_u) = (lw as usize, lh as usize);
        let mut rgb_out = vec![0u8; lw_u * lh_u * 3];
        let mut gray_out = vec![0u8; lw_u * lh_u];
        runner.run(Category::PageTurn, "webp::vp8_lossy_rgb_plus_gray", 1, 5, || {
            let mut dec = image_webp::WebPDecoder::new(Cursor::new(&bytes)).unwrap();
            dec.read_image(&mut rgb_out).unwrap();
            rgb8_row_to_gray(&mut gray_out, &rgb_out);
        });
        runner.run(Category::PageTurn, "webp::vp8_lossy_direct_luma", 1, 5, || {
            kindle_imaging::decode_webp_direct_luma(&bytes, lw_u, lh_u, lw_u * lh_u)
                .unwrap()
                .unwrap()
        });
        if let Ok(dump) = std::env::var("KINDLE_BENCH_WEBP_DUMP") {
            let (_, _, luma) =
                kindle_imaging::decode_webp_direct_luma(&bytes, lw_u, lh_u, lw_u * lh_u)
                    .unwrap()
                    .unwrap();
            std::fs::write(&dump, &luma).expect("write KINDLE_BENCH_WEBP_DUMP");
        }
    }
}

fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn serialize_json(results: &[BenchResult], quick: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"schema_version\": {SCHEMA_VERSION},");
    let _ = writeln!(out, "  \"arch\": {},", json_escape(env::consts::ARCH));
    let _ = writeln!(out, "  \"os\": {},", json_escape(env::consts::OS));
    let _ = writeln!(out, "  \"c_neon\": {},", using_c_neon_kernels());
    let _ = writeln!(out, "  \"quick\": {quick},");
    let _ = writeln!(out, "  \"results\": [");
    for (idx, r) in results.iter().enumerate() {
        let comma = if idx + 1 < results.len() { "," } else { "" };
        let _ = writeln!(
            out,
            "    {{\"name\": {}, \"category\": {}, \"median_ms\": {:.6}, \"min_ms\": {:.6}, \"p95_ms\": {:.6}, \"avg_ms\": {:.6}, \"iters\": {}}}{comma}",
            json_escape(&r.name),
            json_escape(r.category),
            r.median_ms,
            r.min_ms,
            r.p95_ms,
            r.avg_ms,
            r.iters
        );
    }
    let _ = writeln!(out, "  ]");
    let _ = writeln!(out, "}}");
    out
}

/// Extract `"name"` -> `"median_ms"` pairs from a JSON snapshot written by
/// [`serialize_json`], without adding external JSON crate dependencies.
fn parse_baseline_medians(json: &str) -> Result<BTreeMap<String, f64>, String> {
    let mut map = BTreeMap::new();
    let results_pos = json
        .find("\"results\"")
        .ok_or_else(|| "baseline JSON missing \"results\" key".to_string())?;
    let mut cursor = &json[results_pos..];
    while let Some(obj_start) = cursor.find('{') {
        let rest = &cursor[obj_start + 1..];
        let Some(obj_end) = rest.find('}') else {
            return Err("unterminated result object in baseline JSON".to_string());
        };
        let obj = &rest[..obj_end];
        if let (Some(name), Some(median)) = (
            extract_json_string(obj, "\"name\""),
            extract_json_f64(obj, "\"median_ms\""),
        ) {
            map.insert(name, median);
        }
        cursor = &rest[obj_end + 1..];
    }
    if map.is_empty() {
        return Err("baseline JSON contained no benchmark results".to_string());
    }
    Ok(map)
}

fn extract_json_string(obj: &str, key: &str) -> Option<String> {
    let after_key = &obj[obj.find(key)? + key.len()..];
    let after_colon = &after_key[after_key.find(':')? + 1..];
    let open = after_colon.find('"')?;
    let mut chars = after_colon[open + 1..].chars();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let esc = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn extract_json_f64(obj: &str, key: &str) -> Option<f64> {
    let after_key = &obj[obj.find(key)? + key.len()..];
    let after_colon = after_key[after_key.find(':')? + 1..].trim_start();
    let end = after_colon
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
        .unwrap_or(after_colon.len());
    after_colon[..end].parse::<f64>().ok()
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, contents)
        .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path)
        .map_err(|e| format!("failed to rename {} to {}: {e}", tmp.display(), path.display()))
}

fn evaluate_regressions(
    results: &[BenchResult],
    baseline: &BTreeMap<String, f64>,
    max_regression_pct: f64,
) -> Vec<(String, f64, f64, f64)> {
    let mut regressed = Vec::new();
    for r in results {
        let Some(&base_ms) = baseline.get(&r.name) else {
            continue;
        };
        // Ignore sub-microsecond noise floors where timer resolution dominates.
        if base_ms < 0.005 {
            continue;
        }
        let delta_pct = ((r.median_ms - base_ms) / base_ms) * 100.0;
        if delta_pct > max_regression_pct {
            regressed.push((r.name.clone(), base_ms, r.median_ms, delta_pct));
        }
    }
    regressed
}

fn print_table(results: &[BenchResult], baseline: Option<&BTreeMap<String, f64>>) {
    println!(
        "kindle-bench (arch={}, os={}, c_neon={})",
        env::consts::ARCH,
        env::consts::OS,
        using_c_neon_kernels()
    );
    if baseline.is_some() {
        println!(
            "{:<10} {:<44} {:>9} {:>9} {:>9} {:>10} {:>8}",
            "category", "benchmark", "median", "min", "p95", "delta", "speedup"
        );
        println!("{}", "-".repeat(106));
    } else {
        println!(
            "{:<10} {:<44} {:>9} {:>9} {:>9} {:>9}",
            "category", "benchmark", "median", "min", "p95", "avg"
        );
        println!("{}", "-".repeat(96));
    }
    for r in results {
        if let Some(base_map) = baseline {
            let (delta_str, speedup_str) = match base_map.get(&r.name).copied() {
                Some(base) if base >= 0.005 => {
                    let delta_pct = ((r.median_ms - base) / base) * 100.0;
                    let speedup = if r.median_ms > 0.0 {
                        base / r.median_ms
                    } else {
                        f64::INFINITY
                    };
                    (format!("{delta_pct:+8.1}%"), format!("{speedup:7.2}x"))
                }
                Some(_) => ("   <noise".to_string(), "     n/a".to_string()),
                None => ("      new".to_string(), "     n/a".to_string()),
            };
            println!(
                "{:<10} {:<44} {:>7.3}ms {:>7.3}ms {:>7.3}ms {:>10} {:>8}",
                r.category, r.name, r.median_ms, r.min_ms, r.p95_ms, delta_str, speedup_str
            );
        } else {
            println!(
                "{:<10} {:<44} {:>7.3}ms {:>7.3}ms {:>7.3}ms {:>7.3}ms",
                r.category, r.name, r.median_ms, r.min_ms, r.p95_ms, r.avg_ms
            );
        }
    }
}

fn main() -> ExitCode {
    let opts = match parse_args(env::args().skip(1)) {
        Ok(opts) => opts,
        Err(msg) => {
            eprintln!("error: {msg}\n\n{}", usage());
            return ExitCode::from(1);
        }
    };
    if opts.help {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }

    let baseline = if let Some(path) = opts.compare_path.as_deref() {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!("error: failed to read baseline {}: {e}", path.display());
                return ExitCode::from(1);
            }
        };
        match parse_baseline_medians(&raw) {
            Ok(map) => Some(map),
            Err(e) => {
                eprintln!("error: invalid baseline {}: {e}", path.display());
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };

    let results = run_suite(&opts);
    let json_text = serialize_json(&results, opts.quick);

    if let Some(out_path) = opts.out_path.as_deref()
        && let Err(e) = write_atomic(out_path, &json_text)
    {
        eprintln!("error: {e}");
        return ExitCode::from(1);
    }

    if opts.json {
        print!("{json_text}");
    } else {
        print_table(&results, baseline.as_ref());
    }

    if let (Some(base), Some(max_pct)) = (baseline.as_ref(), opts.fail_regression_pct) {
        let regressed = evaluate_regressions(&results, base, max_pct);
        if !regressed.is_empty() {
            eprintln!("\nRegression threshold (+{max_pct:.1}%) exceeded:");
            for (name, old_ms, new_ms, pct) in regressed {
                eprintln!("  - {name}: {old_ms:.3}ms -> {new_ms:.3}ms ({pct:+.1}%)");
            }
            return ExitCode::from(2);
        }
    }

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_suite_exercises_every_benchmark_and_roundtrips_json() {
        let opts = CliOptions {
            quick: true,
            iters_override: Some(1),
            warmup_override: Some(0),
            ..CliOptions::default()
        };
        let results = run_suite(&opts);
        assert!(results.len() >= 20, "expected full suite coverage");
        assert!(results.iter().any(|r| r.category == "page_turn"));
        assert!(results.iter().any(|r| r.category == "startup"));

        let json = serialize_json(&results, true);
        let parsed = parse_baseline_medians(&json).expect("valid self-serialized JSON");
        assert_eq!(parsed.len(), results.len());
        for r in &results {
            let got = parsed[&r.name];
            assert!((got - r.median_ms).abs() < 1e-5);
        }
    }

    #[test]
    fn regression_detector_flags_slowdowns_and_ignores_noise_floor() {
        let mut base = BTreeMap::new();
        base.insert("fast_op".to_string(), 0.001);
        base.insert("steady_op".to_string(), 10.0);
        base.insert("slow_op".to_string(), 10.0);

        let cur = vec![
            BenchResult {
                name: "fast_op".to_string(),
                category: "startup",
                median_ms: 0.004,
                min_ms: 0.003,
                p95_ms: 0.004,
                avg_ms: 0.004,
                iters: 5,
            },
            BenchResult {
                name: "steady_op".to_string(),
                category: "page_turn",
                median_ms: 10.5,
                min_ms: 10.4,
                p95_ms: 10.6,
                avg_ms: 10.5,
                iters: 5,
            },
            BenchResult {
                name: "slow_op".to_string(),
                category: "page_turn",
                median_ms: 12.5,
                min_ms: 12.4,
                p95_ms: 12.6,
                avg_ms: 12.5,
                iters: 5,
            },
        ];

        let regressed = evaluate_regressions(&cur, &base, 10.0);
        assert_eq!(regressed.len(), 1);
        assert_eq!(regressed[0].0, "slow_op");
        assert!((regressed[0].3 - 25.0).abs() < 1e-6);
    }

    #[test]
    fn cli_parser_rejects_regression_flag_without_compare() {
        let err = parse_args(["--fail-regression-pct".to_string(), "5".to_string()])
            .expect_err("must require --compare");
        assert!(err.contains("--compare"));
    }
}
