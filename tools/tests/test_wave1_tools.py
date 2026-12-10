"""Unit tests for Wave 1 declarative build, sync, shared CA bundle, and extended repo_lint."""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

TOOLS_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(TOOLS_DIR))

import build_app  # type: ignore[import-not-found]
import build_shared_assets  # type: ignore[import-not-found]
import repo_lint  # type: ignore[import-not-found]
import sync_apps  # type: ignore[import-not-found]


class Wave1ToolsTests(unittest.TestCase):
    def test_build_app_manifest_and_declarative_kual_staging(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            toml_path = root / "kindle-app.toml"
            toml_path.write_text(
                '[app]\n'
                'id = "sample"\n'
                'name = "Sample Reader"\n'
                'bin = "sample"\n'
                'version = "0.2.0"\n'
                '[build]\n'
                'features = ["kindle"]\n'
                'default_args = ["--kindle"]\n'
                '[kual]\n'
                'enabled = true\n',
                encoding="utf-8",
            )
            manifest = build_app.load_app_manifest(toml_path)
            self.assertEqual(manifest.app_id, "sample")
            self.assertEqual(manifest.cargo_features, ("kindle",))

            staging = root / "staging"
            build_app.stage_declarative_files(manifest, staging)
            launch_sh = staging / "sample" / "launch.sh"
            set_prof = staging / "extensions" / "sample" / "set-profile.sh"
            menu = json.loads((staging / "extensions" / "sample" / "menu.json").read_text(encoding="utf-8"))
            self.assertTrue(launch_sh.is_file())
            self.assertTrue(set_prof.is_file())
            self.assertEqual(len(menu["items"][0]["items"]), 3)

            # Verify POSIX sh syntax and pw6 acceptance.
            subprocess.run(["sh", "-n", str(launch_sh)], check=True)
            subprocess.run(["sh", "-n", str(set_prof)], check=True)
            env = {"SAMPLE_HOME": str(root / "home"), "PATH": "/usr/bin:/bin"}
            subprocess.run(["sh", str(set_prof), "pw6"], check=True, env=env)
            self.assertEqual(
                (root / "home" / "data" / "device-profile").read_text(encoding="utf-8").strip(),
                "pw6",
            )

    def test_build_app_extended_declarative_schema_and_staging_rules(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(
                '[package]\nname = "demo"\nversion = "1.2.3"\n', encoding="utf-8"
            )
            (root / "assets").mkdir()
            (root / "assets/a.txt").write_text("alpha", encoding="utf-8")
            (root / "assets/b.txt").write_text("beta", encoding="utf-8")
            (root / "packaging").mkdir()
            (root / "packaging/launch.sh").write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
            (root / "kindle-app.toml").write_text(
                '[app]\n'
                'id = "demo"\n'
                'name = "Demo App"\n'
                'version = "@cargo"\n'
                '[build]\n'
                'features = ["kindle"]\n'
                'symbol_order_file = "packaging/startup-trace-symbols.txt"\n'
                'offline = true\n'
                '[launcher]\n'
                'sources = ["packaging/demo_launcher.c"]\n'
                'cpu = "cortex_a8"\n'
                'cflags = ["-O2", "-s"]\n'
                '[staging]\n'
                'dir = "dist/kindle"\n'
                'notices_dir = "demo/licenses/kindle-dev-kit"\n'
                '[[staging.files]]\n'
                'src = "packaging/launch.sh"\n'
                'dst = "demo/launch.sh"\n'
                'mode = "0755"\n'
                '[[staging.files]]\n'
                'src = "assets/*.txt"\n'
                'dst = "demo/assets"\n'
                'glob = true\n'
                '[[staging.files]]\n'
                'src = "missing-optional.txt"\n'
                'dst = "demo/optional.txt"\n'
                'optional = true\n'
                '[package]\n'
                'mode = "dev_bundle"\n'
                'output = "dist/demo-{version}.zip"\n'
                'bundle_app_name = "demo-kindle"\n',
                encoding="utf-8",
            )
            manifest = build_app.load_app_manifest(root / "kindle-app.toml")
            self.assertEqual(manifest.version, "1.2.3")
            self.assertEqual(manifest.launcher.cpu, "cortex_a8")
            self.assertEqual(manifest.launcher.sources, ("packaging/demo_launcher.c",))
            self.assertFalse(manifest.staging.use_declarative_launch_sh)
            self.assertEqual(manifest.package.bundle_app_name, "demo-kindle")

            staging = root / "stage-out"
            build_app._stage_explicit_rules(
                manifest, root, TOOLS_DIR.parent, root / "target", root / "target/p", staging
            )
            self.assertTrue((staging / "demo/launch.sh").is_file())
            self.assertEqual((staging / "demo/assets/a.txt").read_text(encoding="utf-8"), "alpha")
            self.assertEqual((staging / "demo/assets/b.txt").read_text(encoding="utf-8"), "beta")
            self.assertFalse((staging / "demo/optional.txt").exists())

            with self.assertRaises(ValueError):
                build_app.build_and_package(
                    root, TOOLS_DIR.parent, profile="release-fast", byte_verified=True
                )

    def test_repo_lint_enforces_wave1_profile_and_forbidden_deps(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "bad-app"
            (app / "src").mkdir(parents=True)
            (app / "src" / "main.rs").write_text("fn main() { kindle_hot_pages::record(); }\n", encoding="utf-8")
            (app / "Cargo.toml").write_text(
                '[package]\nname = "bad-app"\nversion = "0.1.0"\n'
                '[dependencies]\n'
                'owned_ttf_parser = "0.25"\n'
                'kindle-eink-ui = { path = "../kdk" }\n'
                '[profile.release]\n'
                'lto = "thin"\n'
                'codegen-units = 16\n',
                encoding="utf-8",
            )
            (app / "kindle-app.toml").write_text('[app]\nid = "bad-app"\n', encoding="utf-8")
            errs = repo_lint.check_app(app)
            joined = "\n".join(errs)
            self.assertIn("owned_ttf_parser", joined)
            self.assertIn('lto = "fat"', joined)
            self.assertIn('panic = "abort"', joined)
            self.assertIn("kindle-eink-ui", joined)
            self.assertIn("kindle-app.toml", joined)

    def test_repo_lint_enforces_app_shell_guardrails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "shell-app"
            (app / "src").mkdir(parents=True)
            (app / "src" / "main.rs").write_text(
                "fn clamp_chip_label(s: &str, n: usize) -> String { s.to_owned() }\n"
                "fn main() {\n"
                "    kindle_hot_pages::record();\n"
                "    bottom_nav(ui, &[], 0);\n"
                "    toast(ui, \"hi\");\n"
                "}\n",
                encoding="utf-8",
            )
            (app / "Cargo.toml").write_text(
                '[package]\nname = "shell-app"\nversion = "0.1.0"\n'
                '[dependencies]\n'
                'kindle-app-shell = { path = "../kdk/crates/kindle-app-shell" }\n'
                '[profile.release]\n'
                'lto = "fat"\n'
                'codegen-units = 1\n'
                'panic = "abort"\n',
                encoding="utf-8",
            )
            errs = repo_lint.check_app(app)
            joined = "\n".join(errs)
            self.assertIn("clamp_chip_label", joined)
            self.assertIn("bypasses `kindle-app-shell`", joined)

            # Once migrated onto kindle-app-shell helpers, check_app passes cleanly.
            (app / "src" / "main.rs").write_text(
                "fn main() {\n"
                "    kindle_hot_pages::record();\n"
                "    kindle_app_shell::render_shell_bottom_nav(ui, &[], 0);\n"
                "    kindle_app_shell::render_toast_overlay(ui, Some(\"hi\"), true);\n"
                "}\n",
                encoding="utf-8",
            )
            self.assertEqual(repo_lint.check_app(app), [])

    def test_repo_lint_enforces_unified_reader_engine_guardrails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "reader-app"
            (app / "src").mkdir(parents=True)
            (app / "src" / "main.rs").write_text(
                "struct ArcMeasurer;\n"
                "fn try_render_double_spread() {}\n"
                "fn main() { kindle_hot_pages::record(); }\n",
                encoding="utf-8",
            )
            (app / "Cargo.toml").write_text(
                '[package]\nname = "reader-app"\nversion = "0.1.0"\n'
                '[dependencies]\n'
                'kindle-reader-kit = { path = "../kdk/crates/kindle-reader-kit" }\n'
                '[profile.release]\n'
                'lto = "fat"\n'
                'codegen-units = 1\n'
                'panic = "abort"\n'
                '[profile.release.package.kindle-reader-kit]\n'
                'opt-level = 3\n',
                encoding="utf-8",
            )
            errs = repo_lint.check_app(app)
            joined = "\n".join(errs)
            self.assertIn("try_render_double_spread", joined)
            self.assertIn("ArcMeasurer", joined)

            (app / "src" / "main.rs").write_text(
                "fn main() { kindle_hot_pages::record(); }\n",
                encoding="utf-8",
            )
            self.assertEqual(repo_lint.check_app(app), [])

    def test_sync_apps_reports_missing_repo_cleanly(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rows = sync_apps.audit_apps(
                TOOLS_DIR.parent,
                Path(tmp),
                apps=("nonexistent-app",),
                target_sha="0000000000000000000000000000000000000000",
            )
            self.assertEqual(len(rows), 1)
            self.assertFalse(rows[0].aligned)
            self.assertTrue(rows[0].lint_errors)


if __name__ == "__main__":
    unittest.main()
