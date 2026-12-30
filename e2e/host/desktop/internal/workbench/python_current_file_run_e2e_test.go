package workbench

import (
	"cmp"
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/1lck/Lithe-IDEA/desktop/internal/core"
	"github.com/1lck/Lithe-IDEA/desktop/internal/i18n"
	"github.com/1lck/Lithe-IDEA/desktop/internal/store"
	"github.com/1lck/Lithe-IDEA/desktop/internal/toolchain"
)

// pythonRunInterpreter is where a current-file run test expects the
// interpreter to come from.
type pythonRunInterpreter int

const (
	// The project's own .venv, found by the lookup.
	projectEnvironment pythonRunInterpreter = iota
	// An installation pinned for the project, as the Toolchains page does.
	pinnedInstallation
	// A virtual environment outside the project, pinned for the project. Its
	// python links to the interpreter it was made from, outside the
	// environment, so Lithe must start it from the environment's own path.
	pinnedEnvironment
	// The Python executable override setting, which build, run and pytest
	// use before the lookup.
	executableOverride
)

func TestPythonSupportPluginRunCurrentFile(t *testing.T) {
	checkPythonCurrentFileRun(t, projectEnvironment)
}

// TestPythonSupportPluginRunCurrentFilePinnedInterpreter pins another
// interpreter for the project, as the Toolchains page does, and expects the
// run to use it over the project's .venv.
func TestPythonSupportPluginRunCurrentFilePinnedInterpreter(t *testing.T) {
	checkPythonCurrentFileRun(t, pinnedInstallation)
}

// TestPythonSupportPluginRunCurrentFilePinnedEnvironment pins a virtual
// environment made outside the project and expects the run to happen inside
// it: sys.prefix is the environment, not the interpreter it links to.
func TestPythonSupportPluginRunCurrentFilePinnedEnvironment(t *testing.T) {
	checkPythonCurrentFileRun(t, pinnedEnvironment)
}

// TestPythonSupportPluginRunCurrentFileInterpreterOverride sets the Python
// executable override to an environment outside the project and expects the
// run to use it over the project's .venv.
func TestPythonSupportPluginRunCurrentFileInterpreterOverride(t *testing.T) {
	checkPythonCurrentFileRun(t, executableOverride)
}

func checkPythonCurrentFileRun(t *testing.T, interpreter pythonRunInterpreter) {
	t.Helper()
	archive := pythonArchiveForE2E(t)
	ctx, cancel := context.WithTimeout(t.Context(), time.Minute)
	defer cancel()
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	venv := filepath.Join(root, ".venv")
	python := "python3"
	if runtime.GOOS == "windows" {
		python = "python"
	}
	if output, err := exec.CommandContext(ctx, python, "-m", "venv", "--without-pip", venv).CombinedOutput(); err != nil {
		t.Fatalf("create project environment: %v\n%s", err, output)
	}
	source := filepath.Join(root, "main.py")
	for name, contents := range map[string]string{
		"pyproject.toml": "[project]\nname = 'current-file-run'\nversion = '0.1.0'\n",
		"main.py":        "import sys\n\nif __name__ == '__main__':\n    print('current file ran')\n    print(sys.prefix)\n",
	} {
		if err := os.WriteFile(filepath.Join(root, name), []byte(contents), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	kernel := core.NewClient()
	preferences := store.At(t.TempDir())
	// A headless test has no AppKit event loop to query the system appearance.
	if err := preferences.Save(settingsFile, settings{Theme: themeDark}); err != nil {
		t.Fatal(err)
	}
	// The toolchain resolver reads persisted trust before probing a project .venv.
	trust, err := toolchain.ReadWorkspaceTrust(ctx, kernel, preferences.Dir(), root)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := trust.Save(ctx, kernel, true, false); err != nil {
		t.Fatal(err)
	}
	wantPrefix := venv
	if interpreter == executableOverride {
		overrideDir, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		wantPrefix = filepath.Join(overrideDir, "configured interpreter")
		if output, err := exec.CommandContext(ctx, python, "-m", "venv", "--without-pip", wantPrefix).CombinedOutput(); err != nil {
			t.Fatalf("create configured environment: %v\n%s", err, output)
		}
		configured := filepath.Join(wantPrefix, "bin", "python")
		if runtime.GOOS == "windows" {
			configured = filepath.Join(wantPrefix, "Scripts", "python.exe")
		}
		settings, err := json.Marshal(map[string]map[string]string{
			pythonSupportPluginID: {"pythonExecutable": configured},
		})
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(preferences.Dir(), "plugin-settings.json"), settings, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	h := newHarnessWithOptions(t, Options{
		Kernel: kernel, PluginKernel: kernel, PluginRoot: t.TempDir(), Store: preferences,
		Languages: []string{"en"},
	})
	installPythonArchive(t, ctx, h.app.plugins, archive)
	h.app.reloadPluginLanguages()
	switch interpreter {
	case pinnedInstallation:
		home, version := pythonInstallationForE2E(t, ctx, cmp.Or(os.Getenv("PYTEST_PYTHON"), python))
		wantPrefix = home
		addPythonInstallationForE2E(t, ctx, h, home)
		pinPythonForE2E(t, ctx, kernel, root, home, version)
	case pinnedEnvironment:
		home, version := externalPythonEnvironmentForE2E(t, ctx, python)
		wantPrefix = home
		addPythonInstallationForE2E(t, ctx, h, home)
		pinPythonForE2E(t, ctx, kernel, root, home, version)
	}
	h.open(root)
	p := h.app.project
	if p == nil {
		t.Fatal("the workspace did not open")
	}
	openSource(t, h, p, source)
	h.app.post(func(a *App) {
		a.chooseTitleConfiguration(p, "")
		a.titleRun(p)
	})
	notRunnable := i18n.Shared(h.app.language(), "desktop.title.currentFileNotRunnable")
	awaitStateWithin(t, h, 20*time.Second, "the current file to start running", func() bool {
		for _, notice := range noticeTexts(h.app) {
			if notice == notRunnable {
				var models []string
				for _, instance := range p.build.instances {
					models = append(models, instance.BuildSystemID+": "+instance.modelError)
				}
				t.Fatalf("the toolbar rejected the Python entrypoint: %s\nbuild models: %q", notice, models)
			}
		}
		return p.runConfigs.selected != ""
	})
	run := awaitProcessRun(t, h, p, "main.py", nil)
	checkOutput := func(output string) {
		t.Helper()
		if !strings.Contains(output, "current file ran") || !printsPrefix(output, wantPrefix) {
			t.Fatalf("expected the program to run with sys.prefix %q:\n%s", wantPrefix, output)
		}
	}
	checkOutput(run.output.all())
	saved := p.runConfigs.configuration(p.runConfigs.selected)
	if saved == nil {
		t.Fatal("the toolbar did not select the saved run configuration")
	}
	if ref, ok := saved.BuildReference(); !ok || ref.Run != "main" || ref.TargetID != "" {
		t.Fatalf("current file saved the wrong build reference: %+v", ref)
	}

	for i := range p.build.instances {
		instance := &p.build.instances[i]
		if instance.BuildSystemID != "python" {
			continue
		}
		for _, target := range instance.Model.Targets {
			if target.Name == "main.py" {
				action, ok := buildPrimaryAction(instance, &target)
				if !ok || action.entryID == "" {
					t.Fatal("main.py no longer has a command run in the Build panel")
				}
				h.app.post(func(a *App) {
					a.selectBuildInstance(p, i)
					a.runBuildTargetAction(p, target.ID, action)
				})
				checkOutput(awaitProcessRun(t, h, p, "main.py", run).output.all())
				return
			}
		}
	}
	t.Fatal("the build model no longer exposes the main.py target")
}

// printsPrefix reports whether a line of output names the directory prefix
// once links are resolved. A framework build of Python, such as Homebrew's,
// prints its sys.prefix through the opt link even when it starts from the
// Cellar directory the test resolved and pinned.
func printsPrefix(output, prefix string) bool {
	want, err := filepath.EvalSymlinks(prefix)
	if err != nil {
		return false
	}
	for _, line := range strings.Split(output, "\n") {
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}
		if got, err := filepath.EvalSymlinks(line); err == nil && got == want {
			return true
		}
	}
	return false
}

// TestPythonSupportPluginEditorActionEnsuresConfigurationAndPythonPath exercises
// the full end-to-end flow: clicking the editor gutter Run action on a nested
// Python script invokes lithe/host/run/ensureConfiguration, persists a local
// Python run configuration through Core, selects it in the title bar, injects
// the project root into PYTHONPATH so top-level package imports succeed, reuses
// the same configuration on subsequent runs, and keeps the title-bar selection
// untouched when running a pytest action.
func TestPythonSupportPluginEditorActionEnsuresConfigurationAndPythonPath(t *testing.T) {
	archive := pythonArchiveForE2E(t)
	ctx, cancel := context.WithTimeout(t.Context(), 90*time.Second)
	defer cancel()
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	venv := filepath.Join(root, ".venv")
	python := "python3"
	if runtime.GOOS == "windows" {
		python = "python"
	}
	if output, err := exec.CommandContext(ctx, python, "-m", "venv", "--without-pip", venv).CombinedOutput(); err != nil {
		t.Fatalf("create project environment: %v\n%s", err, output)
	}
	files := map[string]string{
		"pyproject.toml":        "[project]\nname = 'ensure-pythonpath'\nversion = '0.1.0'\n",
		"root_pkg/__init__.py":  "",
		"root_pkg/greet.py":     "VALUE = 'ENSURE_ROOT_PKG_OK'\n",
		"nested/app/run_root.py": "from root_pkg.greet import VALUE\nprint(VALUE)\n",
		"tests/test_keep.py":    "def test_keep():\n    assert True\n",
	}
	for rel, contents := range files {
		full := filepath.Join(root, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(contents), 0o600); err != nil {
			t.Fatal(err)
		}
	}

	kernel := core.NewClient()
	preferences := store.At(t.TempDir())
	if err := preferences.Save(settingsFile, settings{Theme: themeDark}); err != nil {
		t.Fatal(err)
	}
	trust, err := toolchain.ReadWorkspaceTrust(ctx, kernel, preferences.Dir(), root)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := trust.Save(ctx, kernel, true, false); err != nil {
		t.Fatal(err)
	}

	h := newHarnessWithOptions(t, Options{
		Kernel: kernel, PluginKernel: kernel, PluginRoot: t.TempDir(), Store: preferences,
		Languages: []string{"en"},
	})
	installPythonArchive(t, ctx, h.app.plugins, archive)
	h.app.reloadPluginLanguages()
	h.open(root)
	p := h.app.project
	if p == nil {
		t.Fatal("the workspace did not open")
	}

	key := core.RunTypeKey{PluginID: pythonSupportPluginID, BuildSystemID: "python", Type: "python"}
	h.app.post(func(a *App) {
		a.loadTitleRunConfigs(p)
		a.chooseTitleConfiguration(p, "")
	})
	awaitStateWithin(t, h, 15*time.Second, "Python build instance and run type", func() bool {
		return p.runConfigs.runTypeKind(key) != nil && p.hasRunTypeInstance(key) && p.runConfigs.currentFile
	})

	nestedPath := filepath.Join(root, "nested", "app", "run_root.py")
	openSource(t, h, p, nestedPath)
	d := p.docs.byPath(nestedPath)
	if d == nil {
		t.Fatal("nested script did not open")
	}
	awaitStateWithin(t, h, 20*time.Second, "editor gutter run action for nested script", func() bool {
		return len(d.actions) > 0
	})
	scriptAction := d.actions[0]
	h.app.post(func(a *App) { a.runEditorAction(p, d, scriptAction, -1) })

	firstRun := awaitProcessRun(t, h, p, "run_root.py", nil)
	if output := firstRun.output.all(); !strings.Contains(output, "ENSURE_ROOT_PKG_OK") {
		t.Fatalf("nested script did not import top-level package via PYTHONPATH:\n%s", output)
	}
	if p.runConfigs.currentFile {
		t.Fatal("running script via ensureConfiguration did not exit Current File mode")
	}
	selected := p.titleConfiguration()
	if selected == nil || selected.Name != "run_root.py" {
		t.Fatalf("titleConfiguration = %+v, want run_root.py", selected)
	}
	firstID := selected.ID
	localFile := filepath.Join(root, ".lithe", "run", "plugin", pythonSupportPluginID+".local.toml")
	if _, err := os.Stat(localFile); err != nil {
		t.Fatalf("expected Core-written local run config %s: %v", localFile, err)
	}

	// Re-running the same gutter action reuses the existing configuration without duplicating it.
	h.app.post(func(a *App) { a.runEditorAction(p, d, scriptAction, -1) })
	secondRun := awaitProcessRun(t, h, p, "run_root.py", firstRun)
	if output := secondRun.output.all(); !strings.Contains(output, "ENSURE_ROOT_PKG_OK") {
		t.Fatalf("re-run output missing expected token:\n%s", output)
	}
	if after := p.titleConfiguration(); after == nil || after.ID != firstID {
		t.Fatalf("re-run changed configuration from %q to %+v", firstID, after)
	}
}
