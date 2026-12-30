"""Run a Python script or module from a declared run configuration."""

import os
import runpy
import sys


def _find_env_key(target: str) -> str:
    if os.name == "nt":
        upper = target.upper()
        for existing in os.environ:
            if existing.upper() == upper:
                return existing
    return target


def _prepend_pythonpath(root: str) -> None:
    if not root or "\x00" in root:
        return
    key = _find_env_key("PYTHONPATH")
    existing = os.environ.get(key, "")
    parts = [root]
    for entry in existing.split(os.pathsep):
        if entry and entry not in parts:
            parts.append(entry)
    os.environ[key] = os.pathsep.join(parts)


def main() -> None:
    argv = sys.argv[1:]
    sep = argv.index("--")
    flags = argv[:sep]
    rest = argv[sep + 1 :]
    add_root = "--add-content-root" in flags
    cwd = os.path.abspath(os.getcwd())

    if sys.path and sys.path[0] == "":
        sys.path.pop(0)

    if rest and rest[0] == "-m":
        module = rest[1]
        if add_root:
            _prepend_pythonpath(cwd)
        if not sys.path or sys.path[0] != cwd:
            sys.path.insert(0, cwd)
        sys.argv = [module, *rest[2:]]
        runpy.run_module(module, run_name="__main__", alter_sys=True)
        return

    script = rest[0]
    script_dir = os.path.dirname(os.path.abspath(script))
    if add_root:
        try:
            content_root = os.path.commonpath([cwd, script_dir])
        except ValueError:
            content_root = cwd
        _prepend_pythonpath(content_root)
        if content_root not in sys.path:
            sys.path.insert(0, content_root)
    sys.path.insert(0, script_dir)
    sys.argv = [script, *rest[1:]]
    runpy.run_path(script, run_name="__main__")


if __name__ == "__main__":
    main()
