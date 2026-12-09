//! Shared CLI argument parsing and application bootstrap helpers
//! (`KindleAppRunner` foundation) used across independent Kindle apps to
//! eliminate duplicated `main.rs` flag-parsing and device-profile logic.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kindle_fonts::MmapSharedAsset;
use kindle_hw::frontlight::LightCapabilities;
use kindle_hw::profile::DeviceProfile;

use crate::kindle_loop::FrontlightControl;

/// Canonical [`LightCapabilities`] resolution from [`DeviceProfile`].
///
/// Always keys on `profile.id()` and respects `profile.has_frontlight()` /
/// `profile.has_warmth()`, eliminating profile-name mismatch bugs on
/// `Scribe3NoFrontlight` across apps.
#[inline]
pub fn resolve_frontlight_capabilities(profile: DeviceProfile) -> LightCapabilities {
    let mut caps = LightCapabilities::from_profile(profile.id());
    if !profile.has_frontlight() {
        caps.brightness = false;
        caps.warmth = false;
    } else if !profile.has_warmth() {
        caps.warmth = false;
    }
    caps
}

/// Construct an offline/simulated [`FrontlightControl`] honoring `profile`.
pub fn build_frontlight_control(profile: DeviceProfile) -> FrontlightControl {
    FrontlightControl::new(resolve_frontlight_capabilities(profile))
}

/// Discover and wire the Linux sysfs frontlight backend iff `profile` supports
/// frontlight hardware (returns `None` immediately on `Scribe3NoFrontlight`).
#[cfg(target_os = "linux")]
pub fn discover_hardware_frontlight(profile: DeviceProfile) -> Option<FrontlightControl> {
    if !profile.has_frontlight() {
        return None;
    }
    let backend = crate::kindle_loop::SysfsFrontlightBackend::discover()?;
    let mut caps = backend.capabilities();
    if !profile.has_warmth() {
        caps.warmth = false;
    }
    FrontlightControl::with_worker(caps, Arc::new(backend)).ok()
}

/// Load the shared offline Pinyin dictionary using true zero-copy `MAP_SHARED`
/// `mmap` (`MmapSharedAsset` + `Dictionary::from_kime_backing`) when a compiled
/// `dict.kime` binary exists, falling back cleanly to `Dictionary::shared_global`.
pub fn load_shared_pinyin_dictionary(app_data_dir: Option<&Path>) -> kindle_ime::Dictionary {
    let mut kime_candidates: Vec<PathBuf> = Vec::with_capacity(5);
    if let Some(env_path) = env::var_os("KINDLE_PINYIN_DICT")
        && !env_path.is_empty()
    {
        kime_candidates.push(PathBuf::from(env_path));
    }
    kime_candidates.push(PathBuf::from(kindle_ime::DEFAULT_SHARED_KIME_PATH));
    if let Some(dir) = app_data_dir {
        kime_candidates.push(dir.join("pinyin/dict.kime"));
    }
    kime_candidates.push(PathBuf::from("third_party/kindle-dev-kit/assets/pinyin/dict.kime"));
    kime_candidates.push(PathBuf::from("assets/pinyin/dict.kime"));

    for path in &kime_candidates {
        if let Ok(mapped) = MmapSharedAsset::open(path, false)
            && mapped.as_bytes().starts_with(kindle_ime::KIME_MAGIC)
            && let Ok(dict) = kindle_ime::Dictionary::from_kime_backing(Arc::new(mapped))
            && !dict.is_empty()
        {
            return dict;
        }
    }
    kindle_ime::Dictionary::shared_global(app_data_dir).clone()
}

/// Unified `--bench-perf` JSON schema shared across all 4 Kindle apps so
/// cross-app performance comparisons never drift on field names.
#[derive(Clone, Debug, PartialEq)]
pub struct StandardBenchReport {
    pub app_id: String,
    pub profile: String,
    pub first_screen_ms: f64,
    pub first_screen_submit_ms: f64,
    pub page_turn_p50_ms: f64,
    pub page_turn_p95_ms: f64,
    pub page_turn_samples: usize,
}

impl StandardBenchReport {
    /// Format a compact deterministic JSON document without requiring `serde_json`.
    pub fn to_json_string(&self) -> String {
        format!(
            "{{\n  \"app_id\": \"{}\",\n  \"profile\": \"{}\",\n  \"first_screen_ms\": {:.3},\n  \"first_screen_submit_ms\": {:.3},\n  \"page_turn_p50_ms\": {:.3},\n  \"page_turn_p95_ms\": {:.3},\n  \"page_turn_samples\": {}\n}}\n",
            self.app_id.replace('"', "\\\""),
            self.profile.replace('"', "\\\""),
            self.first_screen_ms,
            self.first_screen_submit_ms,
            self.page_turn_p50_ms,
            self.page_turn_p95_ms,
            self.page_turn_samples,
        )
    }
}

/// Canonical CLI options shared by Kindle applications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardCliArgs {
    pub kindle_mode: bool,
    pub preview_addr: Option<String>,
    pub demo_mode: bool,
    pub offline_mode: bool,
    pub dark_mode: bool,
    pub landscape: bool,
    pub device: DeviceProfile,
    pub initial_screen: Option<String>,
    pub data_dir: PathBuf,
    pub capture_path: Option<PathBuf>,
    pub bench_perf_out: Option<PathBuf>,
    pub exit_after_ms: Option<u64>,
    pub show_help: bool,
    pub extra_args: Vec<String>,
}

impl StandardCliArgs {
    pub fn with_defaults(app_id: &str) -> Self {
        let env_key = format!("{}_DATA_DIR", app_id.to_ascii_uppercase().replace('-', "_"));
        let data_dir = env::var_os(&env_key)
            .or_else(|| env::var_os("KINDLE_APP_DATA_DIR"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("/mnt/us/{app_id}/data")));
        Self {
            kindle_mode: false,
            preview_addr: None,
            demo_mode: false,
            offline_mode: false,
            dark_mode: false,
            landscape: false,
            device: DeviceProfile::Scribe,
            initial_screen: None,
            data_dir,
            capture_path: None,
            bench_perf_out: None,
            exit_after_ms: None,
            show_help: false,
            extra_args: Vec::new(),
        }
    }
}

/// Parse any canonical device profile token or common alias (`ksc`, `kpw6`,
/// `paperwhite`, `pw5`, `pw6`, `scribe`, `scribe2`, `scribe3`,
/// `scribe3-nofrontlight`).
pub fn parse_device_profile(raw: &str) -> Option<DeviceProfile> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("ksc") {
        return Some(DeviceProfile::Scribe);
    }
    if trimmed.eq_ignore_ascii_case("kpw6") || trimmed.eq_ignore_ascii_case("paperwhite") {
        return Some(DeviceProfile::Paperwhite6);
    }
    DeviceProfile::parse(trimmed)
}

/// Parse standard Kindle app CLI flags from an iterator of arguments
/// (excluding `argv[0]`). Unknown flags are collected into `extra_args` so
/// individual apps can handle domain-specific options without re-implementing
/// common runtime flags.
pub fn parse_standard_args<I, S>(app_id: &str, args: I) -> Result<StandardCliArgs, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = StandardCliArgs::with_defaults(app_id);
    let mut iter = args.into_iter().map(|s| s.as_ref().to_owned());
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => out.show_help = true,
            "--kindle" | "--native" => out.kindle_mode = true,
            "--preview" => out.preview_addr = Some("127.0.0.1:7878".to_owned()),
            "--preview-addr" => {
                let addr = iter
                    .next()
                    .ok_or_else(|| "--preview-addr requires host:port".to_owned())?;
                out.preview_addr = Some(addr);
            }
            "--demo" => out.demo_mode = true,
            "--offline" => out.offline_mode = true,
            "--dark" => out.dark_mode = true,
            "--landscape" => out.landscape = true,
            "--device" | "--profile" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| format!("{arg} requires a device profile name"))?;
                out.device = parse_device_profile(&raw)
                    .ok_or_else(|| format!("unknown device profile: {raw}"))?;
            }
            "--screen" => {
                let scr = iter
                    .next()
                    .ok_or_else(|| "--screen requires a screen name".to_owned())?;
                out.initial_screen = Some(scr);
            }
            "--data-dir" => {
                let dir = iter
                    .next()
                    .ok_or_else(|| "--data-dir requires a directory path".to_owned())?;
                out.data_dir = PathBuf::from(dir);
            }
            "--capture" => {
                let path = iter
                    .next()
                    .ok_or_else(|| "--capture requires an output PNG path".to_owned())?;
                out.capture_path = Some(PathBuf::from(path));
            }
            "--bench-perf" => {
                let path = iter
                    .next()
                    .ok_or_else(|| "--bench-perf requires a JSON output path".to_owned())?;
                out.bench_perf_out = Some(PathBuf::from(path));
            }
            "--exit-after-ms" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--exit-after-ms requires milliseconds".to_owned())?;
                let ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --exit-after-ms value: {raw}"))?;
                out.exit_after_ms = Some(ms);
            }
            "--library" => {}
            _ => out.extra_args.push(arg),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_flags_and_all_device_profiles() {
        let parsed = parse_standard_args(
            "demo",
            [
                "--preview-addr",
                "127.0.0.1:9090",
                "--device",
                "kpw6",
                "--dark",
                "--landscape",
                "--demo",
                "--data-dir",
                "/tmp/demo-data",
                "--exit-after-ms",
                "1200",
                "--custom-flag",
            ],
        )
        .unwrap();
        assert_eq!(parsed.preview_addr.as_deref(), Some("127.0.0.1:9090"));
        assert_eq!(parsed.device, DeviceProfile::Paperwhite6);
        assert!(parsed.dark_mode);
        assert!(parsed.landscape);
        assert!(parsed.demo_mode);
        assert_eq!(parsed.data_dir, PathBuf::from("/tmp/demo-data"));
        assert_eq!(parsed.exit_after_ms, Some(1200));
        assert_eq!(parsed.extra_args, vec!["--custom-flag"]);

        assert_eq!(parse_device_profile("ksc"), Some(DeviceProfile::Scribe));
        assert_eq!(parse_device_profile("pw5"), Some(DeviceProfile::Paperwhite5));
        assert_eq!(parse_device_profile("scribe3-nofrontlight"), Some(DeviceProfile::Scribe3NoFrontlight));
    }

    #[test]
    fn frontlight_capabilities_disable_brightness_on_scribe3_nofrontlight() {
        let no_fl = resolve_frontlight_capabilities(DeviceProfile::Scribe3NoFrontlight);
        assert!(!no_fl.brightness);
        assert!(!no_fl.warmth);

        let scribe = resolve_frontlight_capabilities(DeviceProfile::Scribe);
        assert!(scribe.brightness);
        assert!(scribe.warmth);

        let report = StandardBenchReport {
            app_id: "demo".to_owned(),
            profile: "scribe".to_owned(),
            first_screen_ms: 259.9,
            first_screen_submit_ms: 47.7,
            page_turn_p50_ms: 311.7,
            page_turn_p95_ms: 325.0,
            page_turn_samples: 10,
        };
        let json = report.to_json_string();
        assert!(json.contains("\"first_screen_ms\": 259.900"));
        assert!(json.contains("\"page_turn_p50_ms\": 311.700"));
    }

    #[test]
    fn loads_zero_copy_mmap_kime_dictionary_when_present() {
        let dir = std::env::temp_dir().join(format!("kdk-mmap-kime-{}", std::process::id()));
        let pdir = dir.join("pinyin");
        std::fs::create_dir_all(&pdir).unwrap();
        let src = kindle_ime::Dictionary::from_tsv("ni\t你\t1\nhao\t好\t2\n");
        let kime_path = pdir.join("dict.kime");
        std::fs::write(&kime_path, src.to_kime_bytes()).unwrap();

        let mapped = MmapSharedAsset::open(&kime_path, false).unwrap();
        let dict = kindle_ime::Dictionary::from_kime_backing(Arc::new(mapped)).unwrap();
        assert!(dict.is_zero_copy_kime());
        assert_eq!(dict.key_count(), 2);
        assert_eq!(dict.suggestions("ni")[0].text, "你");
        assert_eq!(dict.suggestions("hao")[0].text, "好");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
