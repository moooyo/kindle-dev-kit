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


if __name__ == "__main__":
    unittest.main()
