from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import repo_lint  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]


class RepoLintTests(unittest.TestCase):
    def test_live_repository_passes_all_checks(self) -> None:
        errors = repo_lint.run_all_checks(REPO_ROOT)
        self.assertEqual(errors, [])

    def test_detects_bashism_in_posix_shell_library(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "sh").mkdir()
            (root / "sh/bad.sh").write_text(
                "#!/bin/sh\nf() {\n    local x=1\n    [[ $x == 1 ]]\n}\n",
                encoding="utf-8",
            )
            errors = repo_lint.check_posix_shell_scripts(root)
            self.assertEqual(len(errors), 1)
            self.assertIn("bashism", errors[0])

    def test_detects_disallowed_crate_dependency(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for crate in repo_lint.CRATE_DEP_BUDGETS:
                p = root / "crates" / crate
                p.mkdir(parents=True)
                (p / "Cargo.toml").write_text("[package]\nname = 'x'\n[dependencies]\n", encoding="utf-8")
            (root / "crates/kindle-hw/Cargo.toml").write_text(
                '[package]\nname = "kindle-hw"\n[dependencies]\nserde = "1"\n',
                encoding="utf-8",
            )
            errors = repo_lint.check_crate_dependency_budgets(root)
            self.assertEqual(len(errors), 1)
            self.assertIn("kindle-hw", errors[0])
            self.assertIn("serde", errors[0])

    def test_detects_forbidden_slint_dependencies(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            crate_dir = root / "crates/sample"
            crate_dir.mkdir(parents=True)
            (crate_dir / "Cargo.toml").write_text(
                '[package]\nname = "sample"\n'
                '[dependencies]\nslint = "1.17.1"\n'
                '[build-dependencies]\nslint-build = "1.17.1"\n',
                encoding="utf-8",
            )
            tpl_dir = root / "templates/new-kindle-app"
            tpl_dir.mkdir(parents=True)
            (tpl_dir / "Cargo.toml.example").write_text(
                '[package]\nname = "app"\n'
                '[target.\'cfg(target_os = "linux")\'.dependencies]\n'
                'slint-backend-kindle = { path = "x" }\n',
                encoding="utf-8",
            )
            errors = repo_lint.check_no_slint_dependencies(root)
            self.assertEqual(len(errors), 3)
            self.assertTrue(any("slint'" in e for e in errors))
            self.assertTrue(any("slint-build" in e for e in errors))
            self.assertTrue(any("slint-backend-kindle" in e for e in errors))

    def test_detects_non_stdlib_tool_import(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "tools").mkdir()
            (root / "tools/good.py").write_text("import json\nimport pathlib\n", encoding="utf-8")
            (root / "tools/bad.py").write_text("import definitely_not_in_stdlib_xyz\n", encoding="utf-8")
            errors = repo_lint.check_tools_stdlib_only(root)
            self.assertEqual(len(errors), 1)
            self.assertIn("definitely_not_in_stdlib_xyz", errors[0])

    def test_detects_template_profile_drift_and_broken_doc_links(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tpl = root / "templates/new-kindle-app"
            tpl.mkdir(parents=True)
            (tpl / "Cargo.toml.example").write_text(
                '[profile.release]\nlto = "thin"\ncodegen-units = 16\n'
                '[profile.release-fast]\ninherits = "release"\nlto = "thin"\ncodegen-units = 16\n',
                encoding="utf-8",
            )
            prof_errors = repo_lint.check_template_build_profiles(root)
            self.assertEqual(len(prof_errors), 3)

            (root / "README.md").write_text("See [missing](docs/does-not-exist.md).\n", encoding="utf-8")
            link_errors = repo_lint.check_project_markdown_links(root)
            self.assertEqual(len(link_errors), 1)
            self.assertIn("docs/does-not-exist.md", link_errors[0])

    def _make_clean_app(self, root: Path) -> None:
        (root / "src").mkdir(parents=True)
        (root / "packaging/kindle").mkdir(parents=True)
        (root / "scripts").mkdir(parents=True)
        (root / "Cargo.toml").write_text(
            '[package]\nname = "sample-app"\nversion = "0.1.0"\n'
            "[dependencies]\n"
            'kindle-eink-ui = { path = "third_party/kindle-dev-kit/crates/kindle-eink-ui" }\n'
            'kindle-hot-pages = { path = "third_party/kindle-dev-kit/crates/kindle-hot-pages" }\n',
            encoding="utf-8",
        )
        (root / "src/main.rs").write_text(
            "use kindle_eink_ui::compute_font_fingerprint;\n"
            "use kindle_hot_pages::{RecordConfig, record_current_exe};\n"
            "fn main() {\n"
            "    let _ = compute_font_fingerprint(&[]);\n"
            '    let _ = record_current_exe(std::path::Path::new("hot-pages.v1"), None, &RecordConfig::default());\n'
            "}\n",
            encoding="utf-8",
        )
        (root / "packaging/kindle/launch.sh").write_text(
            "#!/bin/sh\nset -eu\nexec /mnt/us/sample-app/app/sample-app-launcher \"$@\"\n",
            encoding="utf-8",
        )
        (root / "scripts/build-kindle.sh").write_text(
            "#!/usr/bin/env bash\nset -euo pipefail\necho 'using /var/local/kindle-shared'\n",
            encoding="utf-8",
        )

    def test_check_app_passes_clean_app_and_starter_template(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app_root = Path(tmp) / "clean-app"
            self._make_clean_app(app_root)
            self.assertEqual(repo_lint.check_app(app_root), [])
            self.assertEqual(repo_lint.main(["--check-app", str(app_root)]), 0)

            # Copy templates/new-kindle-app into a temp app root with Cargo.toml.
            tpl_copy = Path(tmp) / "starter-copy"
            tpl_src = REPO_ROOT / "templates/new-kindle-app"
            (tpl_copy / "src").mkdir(parents=True)
            (tpl_copy / "packaging/kindle").mkdir(parents=True)
            (tpl_copy / "Cargo.toml").write_text(
                (tpl_src / "Cargo.toml.example").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            (tpl_copy / "src/main.rs").write_text(
                (tpl_src / "src/main.rs").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            (tpl_copy / "packaging/kindle/launch.sh").write_text(
                (tpl_src / "packaging/kindle/launch.sh").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            self.assertEqual(repo_lint.check_app(tpl_copy), [])

    def test_check_app_detects_slint_and_unused_clap(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app_root = Path(tmp) / "bad-deps"
            self._make_clean_app(app_root)
            (app_root / "Cargo.toml").write_text(
                '[package]\nname = "bad-deps"\n'
                "[dependencies]\n"
                'slint = "1.17"\n'
                'clap = "4"\n',
                encoding="utf-8",
            )
            errors = repo_lint.check_app(app_root)
            self.assertTrue(any("Slint" in e for e in errors), errors)
            self.assertTrue(any("unused 'clap'" in e for e in errors), errors)

            # If clap IS genuinely referenced via clap::, unused-clap error clears.
            (app_root / "src/main.rs").write_text(
                "fn main() {\n"
                "    let _ = clap::Command::new(\"x\");\n"
                "    let _ = kindle_hot_pages::RecordConfig::default();\n"
                "}\n",
                encoding="utf-8",
            )
            errors_with_clap = repo_lint.check_app(app_root)
            self.assertFalse(any("unused 'clap'" in e for e in errors_with_clap), errors_with_clap)
            self.assertTrue(any("Slint" in e for e in errors_with_clap), errors_with_clap)

    def test_check_app_detects_bloated_launch_sh_and_missing_hot_pages(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app_root = Path(tmp) / "legacy-app"
            self._make_clean_app(app_root)
            (app_root / "packaging/kindle/launch.sh").write_text(
                "#!/bin/sh\n" + ("echo legacy\n" * 350),
                encoding="utf-8",
            )
            (app_root / "src/main.rs").write_text(
                "// kindle_hot_pages mentioned only in a comment\nfn main() {}\n",
                encoding="utf-8",
            )
            errors = repo_lint.check_app(app_root)
            self.assertTrue(any("launch.sh" in e for e in errors), errors)
            self.assertTrue(any("hot-pages" in e for e in errors), errors)

    def test_check_app_detects_duplicated_fingerprint_kthm_and_staged_fonts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app_root = Path(tmp) / "dup-app"
            self._make_clean_app(app_root)
            (app_root / "src/util.rs").write_text(
                "pub fn compute_font_fingerprint() -> u64 { 0 }\n"
                'pub const KTHM_MAGIC: &[u8; 4] = b"KTHM";\n',
                encoding="utf-8",
            )
            (app_root / "scripts/build-kindle.sh").write_text(
                "#!/usr/bin/env bash\n"
                "gunzip -c assets/NotoSansSC-Regular.otf.gz > dist/fonts/NotoSansSC-Regular.otf\n",
                encoding="utf-8",
            )
            oversized = app_root / "packaging/kindle/NotoSerifSC-Regular.otf"
            oversized.write_bytes(b"0" * (repo_lint.MAX_STAGED_APP_FONT_BYTES + 1))

            errors = repo_lint.check_app(app_root)
            self.assertTrue(any("compute_font_fingerprint" in e for e in errors), errors)
            self.assertTrue(any("KTHM" in e for e in errors), errors)
            self.assertTrue(any("build-kindle.sh" in e for e in errors), errors)
            self.assertTrue(any("raw staged font" in e for e in errors), errors)
            self.assertEqual(repo_lint.main(["--check-app", str(app_root)]), 1)


if __name__ == "__main__":
    unittest.main()
