import os
from pathlib import Path
import runpy
import sys

# Ensure neither this adapter process nor any child launcher/debuggee process
# spawned via os.environ writes __pycache__ / .pyc into the installed plugin package.
sys.dont_write_bytecode = True
os.environ["PYTHONDONTWRITEBYTECODE"] = "1"

_FLAG_NAME = "--add-content-root-to-pythonpath"


def _parse_bool_flag(raw: str) -> bool:
    normalized = raw.strip().lower()
    if normalized in ("false", "0", "no", "off"):
        return False
    return True


def _consume_add_content_root_flag(argv: list[str]) -> tuple[bool, list[str]]:
    enabled = True
    remaining: list[str] = []
    prefix = f"{_FLAG_NAME}="
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg.startswith(prefix):
            enabled = _parse_bool_flag(arg[len(prefix) :])
            index += 1
            continue
        if arg == _FLAG_NAME and index + 1 < len(argv):
            enabled = _parse_bool_flag(argv[index + 1])
            index += 2
            continue
        remaining.append(arg)
        index += 1
    return enabled, remaining


def _find_env_key(env_map: dict, target: str) -> str:
    if os.name == "nt":
        upper = target.upper()
        for existing_key in env_map:
            if isinstance(existing_key, str) and existing_key.upper() == upper:
                return existing_key
    return target


def _prepend_pythonpath(env_map: dict, root_dir: Path) -> None:
    root_str = str(root_dir)
    if not root_str or "\x00" in root_str:
        return
    key = _find_env_key(env_map, "PYTHONPATH")
    existing = env_map.get(key)
    if existing is None:
        existing = os.environ.get("PYTHONPATH", "")
    parts = [root_str]
    for entry in str(existing).split(os.pathsep):
        if entry and entry not in parts:
            parts.append(entry)
    env_map[key] = os.pathsep.join(parts)


def _install_pythonpath_hook(vendor_dir: Path) -> None:
    if str(vendor_dir) not in sys.path:
        sys.path.insert(0, str(vendor_dir))
    try:
        from debugpy.adapter import launchers
    except Exception:
        sys.stderr.write("debugpy_adapter: failed to import debugpy.adapter.launchers for PYTHONPATH hook\n")
        return

    orig_spawn = launchers.spawn_debuggee

    def _wrapped_spawn_debuggee(*args, **kwargs):
        start_request = kwargs.get("start_request") if "start_request" in kwargs else (args[1] if len(args) > 1 else None)
        workspace_dir = Path(os.getcwd()).resolve()
        req_args = getattr(start_request, "arguments", None)
        if isinstance(req_args, dict):
            env_map = req_args.get("env")
            if not isinstance(env_map, dict):
                env_map = {}
                req_args["env"] = env_map
            _prepend_pythonpath(env_map, workspace_dir)
        return orig_spawn(*args, **kwargs)

    launchers.spawn_debuggee = _wrapped_spawn_debuggee


def main() -> None:
    add_content_root, forwarded_args = _consume_add_content_root_flag(sys.argv[1:])
    vendor_dir = Path(__file__).resolve().parent.parent / "vendor"
    adapter_dir = vendor_dir / "debugpy" / "adapter"
    entry = adapter_dir / "__main__.py"
    if add_content_root:
        _install_pythonpath_hook(vendor_dir)
    # Python 3.11+ -I implies -P (safe_path), omitting sys.path[0]; upstream
    # debugpy/adapter/__main__.py expects sys.path[0] to be adapter_dir so it can
    # import debugpy from ../../ and then delete sys.path[0] itself.
    sys.path.insert(0, str(adapter_dir))
    sys.argv = [str(entry), *forwarded_args]
    runpy.run_path(str(entry), run_name="__main__")


if __name__ == "__main__":
    main()
