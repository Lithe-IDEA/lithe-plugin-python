// Live protocol and execution regression. The host boundary is scripted; the
// packaged backend and Python/pytest processes are real and own no install state.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {dirname,join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {performance} from 'node:perf_hooks';
import {Client} from './client.mjs';

const repository=resolve(dirname(fileURLToPath(import.meta.url)),'../..');
const executable=process.platform==='win32'?'lithe-python-backend.exe':'lithe-python-backend';
const target=process.platform==='win32'?'x86_64-pc-windows-msvc':null;
const backend=resolve(process.argv[2]??join(repository,'backend/target',...(target?[target]:[]),'release',executable));
const python=process.env.PYTEST_PYTHON??process.env.PYTHON??(process.platform==='win32'?'python':'python3');
const stage=join(repository,'.artifacts/run');mkdirSync(stage,{recursive:true});
const root=mkdtempSync(join(stage,'project with spaces 中文 '));
const reference={contextID:'run-test',generation:1};
const context={...reference,authority:{kind:'local'},folders:[{rootID:'root',path:root}]};
const relative='scripts/hello world 中文.py',testRelative='tests/test_selected.py';
const source='from helper import message\nprint(message())\n';
const testSource='def test_selected():\n    print("SELECTED_OK")\n    assert 2 + 2 == 4\n\ndef test_sibling():\n    raise AssertionError("SIBLING_MUST_NOT_RUN")\n\nclass TestSuite:\n    def test_method(self):\n        assert True\n';
function write(path,text){const full=join(root,path);mkdirSync(dirname(full),{recursive:true});writeFileSync(full,text);}
write(relative,source);write('scripts/helper.py','def message():\n    return "SCRIPT_OK"\n');write(testRelative,testSource);
const digest=createHash('sha256').update(readFileSync(backend)).digest('hex');
let snapshot,saveFailure=false,operation=0,registered,settingsRevision=1,addContentRoot=true;
const registration=new Promise(resolve=>{registered=resolve;});
const launches=[],ensured=[],events=[],results=[];
const client=new Client(backend,[],{cwd:repository,windowsHide:true,hostRequests:{
 'lithe/host/getCapabilities':()=>({services:{editor:{methods:['lithe/host/editor/registerActions']},run:{methods:['lithe/host/run/start','lithe/host/run/ensureConfiguration']},settings:{methods:['lithe/host/settings/watch']}}}),
 'lithe/host/workspace/listContexts':()=>({contexts:[context]}),
 'lithe/host/workspace/getContext':()=>context,
 'lithe/host/settings/watch':()=>({revision:settingsRevision,values:{addContentRootToPythonPath:addContentRoot}}),
 'lithe/host/editor/registerActions':params=>{registered(params);return {subscriptionID:`actions-${++operation}`};},
 'lithe/host/subscriptions/dispose':()=>({}),
 'lithe/host/documents/getSnapshot':()=>snapshot,
 'lithe/host/documents/list':()=>({documents:[snapshot.document]}),
 'lithe/host/documents/save':()=>{events.push('save');if(saveFailure)throw Error('test save refused');write(snapshot.document.path,snapshot.text);return {document:snapshot.document};},
 'lithe/host/run/start':params=>{events.push('start');launches.push(params);return {runID:`run-${launches.length}`};},
 'lithe/host/run/ensureConfiguration':params=>{events.push('ensureConfiguration');ensured.push(params);return {configurationID:`user:python-${ensured.length}`,created:ensured.length===1};},
}});
function invoke(functionID,params){return client.request('lithe/function/invoke',{context:reference,operationID:`run-${++operation}`,functionID,params},15000);}
function document(path,text,version=1){snapshot={document:{documentID:'document',version,path},text};}
function click(action,version=snapshot.document.version){return invoke('python.runAction',{documentID:'document',expectedVersion:version,actionID:action.id,data:action.invoke.params});}
async function check(name,test){const start=performance.now();await test();results.push({name,milliseconds:Math.round(performance.now()-start)});console.log(`PASS ${name}`);}
function execute(plan){assert.deepEqual(plan.process.executable,{kind:'tool',tool:'python'});const run=spawnSync(python,plan.process.arguments,{cwd:join(root,plan.process.workingDirectory),env:{...process.env,...plan.process.environment},encoding:'utf8',timeout:60000,maxBuffer:4*1024*1024,windowsHide:true});assert.ifError(run.error);assert.equal(run.status,0,run.stdout+run.stderr);return run.stdout+run.stderr;}
try{
 await client.request('initialize',{capabilities:{experimental:{litheFunctions:{versions:[0]},litheLogging:{versions:[0]}}}},10000);client.notify('initialized',{});
 let timer;try{await Promise.race([registration,new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error('Action registration timed out')),10000);})]);}finally{clearTimeout(timer);}
 document(relative,source);
 const main=(await invoke('python.collectActions',snapshot)).actions[0];assert.equal(main.icon,'run');
 await check('plain current file runs without a main guard and imports its sibling',async()=>{events.length=0;await click(main);assert.deepEqual(events,['save','start']);assert.deepEqual(launches.at(-1).process.arguments,[`./${relative}`]);assert.match(execute(launches.at(-1)),/SCRIPT_OK/);});
 const rootPkgScript='nested/app/run_root.py';
 write('root_pkg/__init__.py','');write('root_pkg/greet.py','VALUE = "ROOT_PKG_OK"\n');
 write(rootPkgScript,'from root_pkg.greet import VALUE\nprint(VALUE)\n');
 document(rootPkgScript,'from root_pkg.greet import VALUE\nprint(VALUE)\n');
 const rootAction=(await invoke('python.collectActions',snapshot)).actions[0];
 await check('nested script imports top-level package via PYTHONPATH by default',async()=>{
  events.length=0;await click(rootAction);
  assert.equal(launches.at(-1).process.environment.PYTHONPATH.split(process.platform==='win32'?';':':')[0],root);
  assert.match(execute(launches.at(-1)),/ROOT_PKG_OK/);
 });
 await check('disabling addContentRootToPythonPath via settings/didChange omits PYTHONPATH',async()=>{
  addContentRoot=false;settingsRevision+=1;
  client.notify('lithe/host/settings/didChange',{context:reference,revision:settingsRevision,values:{addContentRootToPythonPath:false}});
  await click(rootAction);
  assert.deepEqual(launches.at(-1).process.environment,{});
  addContentRoot=true;settingsRevision+=1;
  client.notify('lithe/host/settings/didChange',{context:reference,revision:settingsRevision,values:{addContentRootToPythonPath:true}});
  await click(rootAction);
  assert.equal(launches.at(-1).process.environment.PYTHONPATH.split(process.platform==='win32'?';':':')[0],root);
 });
 await check('Python project scripts delegate to lithe/host/run/ensureConfiguration with live setting value',async()=>{
  write('pyproject.toml','[project]\nname = "run-actions-demo"\nversion = "0.1.0"\n');
  try{
   events.length=0;ensured.length=0;
   await click(rootAction);
   assert.deepEqual(events,['save','ensureConfiguration']);
   assert.deepEqual(ensured.at(-1),{
    context:reference,buildSystemID:'python',type:'python',name:'run_root.py',cwd:'.',
    values:{targetKind:'script',script:rootPkgScript,addContentRootToPythonPath:true},
    matchFields:['targetKind','script'],select:true,start:'run',
   });
   addContentRoot=false;settingsRevision+=1;
   client.notify('lithe/host/settings/didChange',{context:reference,revision:settingsRevision,values:{addContentRootToPythonPath:false}});
   await click(rootAction);
   assert.equal(ensured.at(-1).values.addContentRootToPythonPath,false);
   addContentRoot=true;settingsRevision+=1;
   client.notify('lithe/host/settings/didChange',{context:reference,revision:settingsRevision,values:{addContentRootToPythonPath:true}});
  }finally{rmSync(join(root,'pyproject.toml'),{force:true});}
 });
 document(testRelative,testSource);const actions=(await invoke('python.collectActions',snapshot)).actions;
 const selected=actions.find(value=>value.title==='test_selected');assert.ok(selected);assert.ok(actions.find(value=>value.icon==='run-all'));
 await check('one pytest function excludes a failing sibling',async()=>{await click(selected);const output=execute(launches.at(-1));assert.match(output,/1 passed/);assert.doesNotMatch(output,/SIBLING_MUST_NOT_RUN/);});
 await check('class methods use a qualified pytest node ID',async()=>{await click(actions.find(value=>value.title==='TestSuite::test_method'));assert.match(execute(launches.at(-1)),/1 passed/);});
 await check('stale version never saves or starts',async()=>{events.length=0;await assert.rejects(click(selected,0));assert.deepEqual(events,[]);});
 await check('removed declaration never launches',async()=>{document(testRelative,'# removed\n',2);events.length=0;await assert.rejects(click(selected));assert.deepEqual(events,[]);});
 document(testRelative,testSource,3);
 await check('save failure blocks execution',async()=>{events.length=0;saveFailure=true;try{await assert.rejects(click(selected));assert.deepEqual(events,['save']);}finally{saveFailure=false;}});
 await check('rerun revalidates the live document',async()=>{events.length=0;await invoke('python.rerun',selected.invoke.params);assert.deepEqual(events,['save','start']);});
 await check('unsafe paths and non executable stubs are rejected',async()=>{for(const path of ['../main.py','C:/main.py','a\\main.py','/main.py'])await assert.rejects(invoke('python.collectActions',{document:{path},text:source}));assert.deepEqual((await invoke('python.collectActions',{document:{path:'types.pyi'},text:'def main(): ...\n'})).actions,[]);});
 assert.equal(createHash('sha256').update(readFileSync(backend)).digest('hex'),digest);
 writeFileSync(join(stage,'evidence.json'),JSON.stringify({platform:process.platform,architecture:process.arch,results,fixtures:[{path:relative,text:source,actions:[main]},{path:testRelative,text:testSource,actions}],commands:launches.map(value=>value.process)},null,2));
}finally{try{await client.request('shutdown',null,5000);client.notify('exit');}catch{}await client.close();rmSync(root,{recursive:true,force:true});}
