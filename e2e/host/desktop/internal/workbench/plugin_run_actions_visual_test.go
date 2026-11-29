//go:build vivahead && lithevisual

package workbench

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/1lck/Lithe-IDEA/desktop/internal/core"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginservice"
	"github.com/1lck/Lithe-IDEA/desktop/internal/store"
	"github.com/vivaui/viva/app"
	"github.com/vivaui/viva/headless"
)

// This plugin-owned overlay paints public presentation fields from a real
// backend integration run. Execution is covered by scripts/run/actions.mjs;
// these images do not claim an installed-plugin click or a native window.
func TestPluginRunActionsVisual(t *testing.T) {
	data, err := os.ReadFile(os.Getenv("LITHE_RUN_PROJECTION"))
	if err != nil {
		t.Fatal(err)
	}
	var fixtures []struct {
		Path    string
		Text    string
		Actions []pluginservice.EditorAction
	}
	if err := json.Unmarshal(data, &fixtures); err != nil {
		t.Fatal(err)
	}
	if len(fixtures) == 0 {
		t.Fatal("missing integration fixtures")
	}
	out := os.Getenv("LITHE_RUN_VISUAL_OUTPUT")
	if out == "" {
		t.Fatal("missing screenshot output")
	}
	if err := os.MkdirAll(out, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, theme := range []string{"light", "dark"} {
		for _, language := range []string{"en", "zh-Hans"} {
			for _, fixture := range fixtures {
				t.Run(theme+"/"+language+"/"+filepath.Base(fixture.Path), func(t *testing.T) {
					prefs := store.At(t.TempDir())
					if err := prefs.Save(settingsFile, settings{Theme: themeChoice(theme), Language: language, DisableAutoSave: true}); err != nil {
						t.Fatal(err)
					}
					root := filepath.Join(t.TempDir(), "RunSample")
					path := filepath.Join(root, filepath.FromSlash(fixture.Path))
					if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
						t.Fatal(err)
					}
					if err := os.WriteFile(path, []byte(fixture.Text), 0o600); err != nil {
						t.Fatal(err)
					}
					var session *headless.Session
					kernel := &semanticTestKernel{testKernel: &testKernel{Client: core.NewClient()}}
					h := newHarnessWithDriver(t, Options{Kernel: kernel, Store: prefs, Languages: []string{language}}, func(config app.Config) (*app.Driver, func(), error) {
						config.Width, config.Height = 1440, 900
						var err error
						session, err = headless.Open(config, nil, headless.Options{})
						if err != nil {
							return nil, nil, err
						}
						return session.Driver(), session.Close, nil
					})
					h.open(root)
					p := h.app.project
					h.app.openFile(p, path)
					h.settleChain()
					d := p.docs.byPath(path)
					if d == nil {
						t.Fatal("fixture did not open")
					}
					h.app.focusDocument(d.id)
					paint := func() { h.app.invalidator.Invalidate(); h.settleChain() }
					prefix := strings.ReplaceAll(fixture.Path, "/", "-") + "-" + theme + "-" + language
					picture := func(state string) {
						t.Helper()
						if !h.shows(filepath.Base(path)) {
							t.Fatal("editor tab is missing")
						}
						if err := session.Screenshot(filepath.Join(out, prefix+"-"+state+".png")); err != nil {
							t.Fatal(err)
						}
					}
					paint()
					picture("before")
					if len(fixture.Actions) == 0 {
						t.Fatal("real backend returned no actions")
					}
					h.app.post(func(a *App) {
						a.clearEditorActions(d)
						snapshot := editorActionSnapshot{documentID: d.id, version: d.view.Revision(), collection: d.actionCollection}
						a.presentEditorActions(p, snapshot, fixture.Actions, nil, nil)
					})
					paint()
					picture("after")
					selected := fixture.Actions[0]
					for _, action := range fixture.Actions {
						if strings.Contains(strings.ToLower(action.Title), "selected") {
							selected = action
							break
						}
					}
					lane, _, ok := editorActionPresentation(selected.Icon, h.app.colors.Dark)
					if !ok {
						t.Fatal("unknown backend icon")
					}
					slot := -1
					for index, current := range d.actionPanel.lanes {
						if current == lane {
							slot = index
							break
						}
					}
					if slot < 0 {
						t.Fatal("action lane did not render")
					}
					cell := findGutterIconCell(t, d, selected.Range.StartLine-1, slot)
					paint()
					if err := h.driver.Move(cell.X+cell.Width/2, cell.Y+cell.Height/2); err != nil {
						t.Fatal(err)
					}
					paint()
					if !h.shows(selected.Title) {
						t.Fatalf("missing real action tooltip %q", selected.Title)
					}
					picture("hover")
				})
			}
		}
	}
}
