// Render actual backend presentation fields in the pinned Viva workbench.
// This overlay remains in the plugin checkout; the host is never edited.
import assert from 'node:assert/strict';
import {readFileSync,writeFileSync,mkdirSync,existsSync} from 'node:fs';
import {resolve,join,dirname,delimiter} from 'node:path';
import {fileURLToPath} from 'node:url';
import {runTool} from './process.mjs';
const root=resolve(dirname(fileURLToPath(import.meta.url)),'../..');
if(!process.argv[2])throw Error('Usage: node scripts/run/visual.mjs <pinned host checkout>');
const host=resolve(process.argv[2]);
const bashCandidates=process.platform==='win32'
  ? [process.env.LITHE_TEST_BASH,join(process.env.ProgramFiles??'C:\\Program Files','Git','usr','bin','bash.exe'),join(process.env['ProgramFiles(x86)']??'C:\\Program Files (x86)','Git','usr','bin','bash.exe'),'bash.exe'].filter(Boolean)
  : [process.env.LITHE_TEST_BASH??'bash'];
const bash=bashCandidates.find(candidate=>candidate==='bash.exe'||candidate==='bash'||existsSync(candidate));
if(!bash)throw Error('Git Bash is required on Windows; set LITHE_TEST_BASH to bash.exe');
const visualEnv={...process.env};
if(process.platform==='win32'&&existsSync(bash)) {
  const bashDirectory=dirname(resolve(bash));
  const pathKey=Object.keys(visualEnv).find(key=>key.toLowerCase()==='path')??'PATH';
  visualEnv[pathKey]=[bashDirectory,visualEnv[pathKey]].filter(Boolean).join(delimiter);
}
const pin=JSON.parse(readFileSync(join(root,'scripts/run/host.json')));
const revision=(await runTool('git',['-C',host,'rev-parse','HEAD'])).toString().trim();
assert.equal(revision,pin.revision,'Use the pinned host for reproducible images');
const stage=join(root,'.artifacts/run');mkdirSync(stage,{recursive:true});
const evidence=JSON.parse(readFileSync(join(stage,'evidence.json')));
const fixtures=evidence.fixtures.map(fixture=>({Path:fixture.path,Text:fixture.text,Actions:fixture.actions.map(action=>({
 ID:action.id,Title:action.title,Icon:action.icon,
 Range:{StartLine:action.range.start.line,StartColumn:action.range.start.column,EndLine:action.range.end.line,EndColumn:action.range.end.column},
 Alternatives:(action.alternatives??[]).map(choice=>({ID:choice.id,Title:choice.title,Icon:choice.icon}))
}))}));
const projection=join(stage,'projection.json');writeFileSync(projection,JSON.stringify(fixtures));
const overlay=join(stage,'visual-overlay.json');
writeFileSync(overlay,JSON.stringify({Replace:{[join(host,'desktop/internal/workbench/plugin_run_actions_visual_test.go')]:join(root,'e2e/host/desktop/internal/workbench/plugin_run_actions_visual_test.go')}}));
const output=join(root,'docs/assets/current-file-runs');mkdirSync(output,{recursive:true});
const args=['scripts/desktop/desktop-go.sh','test','-json','-overlay',overlay,'-tags','vivahead lithevisual','./internal/workbench','-run','^TestPluginRunActionsVisual$','-count=1','-timeout=120s'];
const log=await runTool(bash,args,{cwd:host,timeout:600000,env:{...visualEnv,LITHE_RUN_PROJECTION:projection,LITHE_RUN_VISUAL_OUTPUT:output}});
writeFileSync(join(stage,'visual-tests.jsonl'),log);
const timings=log.toString().split('\n').filter(Boolean).map(line=>JSON.parse(line)).filter(event=>event.Action==='pass'&&event.Test).map(event=>({test:event.Test,seconds:event.Elapsed}));
assert.ok(timings.length>1,'No screenshot scenarios ran');
writeFileSync(join(stage,'visual-timing.json'),JSON.stringify({host:pin,platform:process.platform,architecture:process.arch,size:[1440,900],timings},null,2));
console.log(`PASS ${timings.length-1} Viva screenshot scenarios (${process.platform}/${process.arch}); output: docs/assets/current-file-runs`);
