import json
import os
from pathlib import Path
import runpy
import sys
from typing import Optional

# Ensure neither this adapter process nor any child launcher/debuggee process
# spawned via os.environ writes __pycache__ / .pyc into the installed plugin package.
sys.dont_write_bytecode = True
os.environ["PYTHONDONTWRITEBYTECODE"] = "1"

_PLUGIN_ID = "io.github.lithe-idea.python-support"
_SETTING_ADD_CONTENT_ROOT = "addContentRootToPythonPath"


def _read_bool_setting(path: Path) -> Optional[bool]:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(data, dict):
        return None
    plugin_cfg = data.get(_PLUGIN_ID)
    if not isinstance(plugin_cfg, dict):
        return None
    val = plugin_cfg.get(_SETTING_ADD_CONTENT_ROOT)
    return val if isinstance(val, bool) else None


def _global_plugin_settings_path() -> Optional[Path]:
    resolved = Path(__file__).resolve()
    try:
        plugins_dir = resolved.parents[3]
    except IndexError:
        return None
    if plugins_dir.name != "plugins":
        return None
    return plugins_dir.parent / "plugin-settings.json"


def _add_content_root_enabled(root_dir: Path) -> bool:
    project_val = _read_bool_setting(root_dir / ".lithe" / "plugin-settings.json")
    if project_val is not None:
        return project_val
    global_path = _global_plugin_settings_path()
    if global_path is not None:
        global_val = _read_bool_setting(global_path)
        if global_val is not None:
            return global_val
    return True


def _prepend_pythonpath(env_map: dict, root_dir: Path) -> None:
    root_str = str(root_dir)
    if not root_str or "\x00" in root_str:
        return
    existing = env_map.get("PYTHONPATH")
    if existing is None:
        existing = os.environ.get("PYTHONPATH", "")
    parts = [root_str]
    for entry in str(existing).split(os.pathsep):
        if entry and entry not in parts:
            parts.append(entry)
    env_map["PYTHONPATH"] = os.pathsep.join(parts)


def _install_pythonpath_hook(vendor_dir: Path) -> None:
    if str(vendor_dir) not in sys.path:
        sys.path.insert(0, str(vendor_dir))
    try:
        from debugpy.adapter import launchers
    except Exception:
        return

    orig_spawn = launchers.spawn_debuggee

    def _wrapped_spawn_debuggee(
        session,
        start_request,
        python,
        launcher_path,
        adapter_host,
        args,
        shell_expand_args,
        cwd,
        console,
        console_title,
        sudo,
    ):
        workspace_dir = Path(os.getcwd()).resolve()
        if _add_content_root_enabled(workspace_dir):
            req_args = getattr(start_request, "arguments", None)
            if isinstance(req_args, dict):
                env_map = req_args.get("env")
                if not isinstance(env_map, dict):
                    env_map = {}
                    req_args["env"] = env_map
                _prepend_pythonpath(env_map, workspace_dir)
        return orig_spawn(
            session,
            start_request,
            python,
            launcher_path,
            adapter_host,
            args,
            shell_expand_args,
            cwd,
            console,
            console_title,
            sudo,
        )

    launchers.spawn_debuggee = _wrapped_spawn_debuggee


def main() -> None:
    vendor_dir = Path(__file__).resolve().parent.parent / "vendor"
    adapter_dir = vendor_dir / "debugpy" / "adapter"
    entry = adapter_dir / "__main__.py"
    _install_pythonpath_hook(vendor_dir)
    # Python 3.11+ -I implies -P (safe_path), omitting sys.path[0]; upstream
    # debugpy/adapter/__main__.py expects sys.path[0] to be adapter_dir so it can
    # import debugpy from ../../ and then delete sys.path[0] itself.
    sys.path.insert(0, str(adapter_dir))
    sys.argv[0] = str(entry)
    runpy.run_path(str(entry), run_name="__main__")


if __name__ == "__main__":
    main()
