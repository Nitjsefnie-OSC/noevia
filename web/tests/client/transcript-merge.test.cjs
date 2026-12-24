const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm'),ts=require('typescript');
const m={};vm.runInNewContext(ts.transpileModule(fs.readFileSync(path.join(__dirname,'../../src/shared/transcript-merge.ts'),'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS}}).outputText,{exports:m});
const u=(c)=>({role:'user',content:c}),a=(c)=>({role:'assistant',content:c});
test('a newer copy that extends the other wins without duplication',()=>{
 assert.deepEqual([...m.mergeTranscripts([u('q')],[u('q'),a('x')]).map(x=>x.content)],['q','x']);
 assert.deepEqual([...m.mergeTranscripts([u('q'),a('x')],[u('q')]).map(x=>x.content)],['q','x']);
});
test('diverged copies keep the shared start, then the other device’s turns, then ours',()=>{
 const theirs=[u('q'),a('laptop answer'),u('laptop follow-up')];
 const ours=[u('q'),a('phone answer')];
 assert.deepEqual([...m.mergeTranscripts(theirs,ours).map(x=>x.content)],['q','laptop answer','laptop follow-up','phone answer']);
});
test('identical copies merge to themselves',()=>{
 const same=[u('q'),a('x')];assert.equal(m.mergeTranscripts(same,same.map(x=>({...x}))).length,2);
});
const roles=(t)=>t.map(x=>x.role).join(',');
test('two answers to the same question keep one, so roles still alternate',()=>{
 const out=m.mergeTranscripts([u('q'),a('short')],[u('q'),a('a longer answer')]);
 assert.equal(roles(out),'user,assistant');assert.equal(out[1].content,'a longer answer');
 const tie=m.mergeTranscripts([u('q'),a('theirs')],[u('q'),a('oursxx')]);assert.equal(tie[1].content,'oursxx');
 const theirsLonger=m.mergeTranscripts([u('q'),a('the much longer answer')],[u('q'),a('x'),u('next')]);
 assert.deepEqual([...theirsLonger.map(x=>x.content)],['q','the much longer answer','next']);
});
test('when the other device went further, its answer stays and every user turn survives',()=>{
 const out=m.mergeTranscripts([u('q'),a('laptop'),u('q2'),a('laptop 2')],[u('q'),a('phone'),u('q3')]);
 assert.equal(roles(out),'user,assistant,user,assistant,user');
 assert.deepEqual([...out.map(x=>x.content)],['q','laptop','q2','laptop 2','q3']);
});
test('#1784: the server-kept interrupted copy never replaces the reply this tab stopped or finished',()=>{
 // Core #679 keeps the reply when the client goes away and keeps observing the engine after Stop, so its copy is longer.
 const server={role:'assistant',content:'partial answer and the words after Stop',interrupted:true};
 const stopped=m.mergeTranscripts([u('q'),server],[u('q'),{role:'assistant',content:'partial answer',stopped:true}]);
 assert.equal(stopped.length,2);assert.equal(stopped[1].content,'partial answer');assert.equal(stopped[1].stopped,true);assert.equal(stopped[1].interrupted,undefined);
 // A reply this tab finished cleanly (no error, not a failure record) is settled here and wins as well.
 const finished=m.mergeTranscripts([u('q'),server],[u('q'),{role:'assistant',content:'short finished answer'}]);assert.equal(finished[1].content,'short finished answer');assert.equal(finished[1].interrupted,undefined);
 // Two server-kept copies (or none) still keep the longer one.
 const both=m.mergeTranscripts([u('q'),server],[u('q'),{...server,content:'partial'}]);assert.equal(both[1].content,server.content);
});
test('#1784 review: a copy cut short by a dropped connection loses to the longer server copy',()=>{
 const server={role:'assistant',content:'the complete answer the server kept after the connection dropped',interrupted:true};
 const failed=m.mergeTranscripts([u('q'),server],[u('q'),{role:'assistant',content:'the complete',error:true,failure:'The connection was lost.'}]);
 assert.equal(failed[1].content,server.content,'an errored copy does not beat the server copy');assert.equal(failed[1].interrupted,true);
 const record={role:'assistant',content:'',toolCalls:[{name:'project_create_file',status:'done',applied:true}],paused:{reason:'stopped',applied:1}};
 const rec=m.mergeTranscripts([u('q'),server],[u('q'),record]);
 assert.equal(rec[1].content,server.content,'the bare changes record of a cut-off reply does not beat the server copy');
 // A person's Stop still wins even with empty text beside a pause.
 const stoppedRecord=m.mergeTranscripts([u('q'),server],[u('q'),{...record,stopped:true}]);assert.equal(stoppedRecord[1].stopped,true);
});
const texts=(t)=>[...t.map(x=>x.content)];
const chat=(line)=>line.split(' ').map((c,i)=>(i%2?a:u)(c));
// What a save does once it knows that the chat has an archive (chat-streams.ts runTranscriptSave).
const aligned=(theirs,ours)=>m.mergeTranscripts(theirs,m.fromServerStart(theirs,ours));
test('#4581: a server copy whose oldest messages were archived is followed by what only this tab has',()=>{
 const whole=chat('q1 a1 q2 a2 q3 a3'),ours=[...whole,u('new')];
 assert.deepEqual(texts(aligned(whole.slice(2),ours)),['q2','a2','q3','a3','new']);
 assert.deepEqual(texts(aligned(whole.slice(3),ours)),['a2','q3','a3','new'],'the server copy may start with a reply');
 assert.deepEqual(texts(aligned([...whole.slice(3),u('laptop'),a('laptop answer')],ours)),['a2','q3','a3','laptop','laptop answer','new'],'the other device wrote on after the archiving');
 // This tab was loaded after an earlier archiving, so its own copy starts with a reply; that reply is archived by now.
 assert.deepEqual(texts(aligned(whole.slice(3),ours.slice(1))),['a2','q3','a3','new']);
});
test('#4581: repeated messages where the archiving cut do not hide where the server copy begins',()=>{
 const whole=chat('ok Done. ok Done. ok Done. x y'),ours=[...whole,u('new')];
 for(const cut of [2,4]) assert.deepEqual(texts(aligned(whole.slice(cut),ours)),[...texts(whole.slice(cut)),'new'],`cut ${cut}`);
 const pair=chat('ok Done.');assert.equal(m.fromServerStart(pair,whole),whole,'the earliest place on a tie');
 assert.equal(m.fromServerStart(chat('p1 r1'),whole),whole,'nothing in common');
});
test('#4581: the answers and versions of a shared turn are joined where the shortened copy holds it',()=>{
 const turn=(answer,version)=>({...u('q2'),answers:[{content:answer},{content:'a2'}],answer:1,branches:[{content:version},{content:'q2'}],branch:1});
 const out=aligned([turn('laptop answer','laptop version'),a('a2')],[u('q1'),a('a1'),turn('phone answer','phone version'),a('a2'),u('new')]);
 assert.deepEqual(texts(out),['q2','a2','new']);
 assert.deepEqual(texts(out[0].answers).sort(),['a2','laptop answer','phone answer']);
 assert.deepEqual(texts(out[0].branches).sort(),['laptop version','phone version','q2']);
});
test('#4581: a turn edited elsewhere to a text this tab holds later is no archiving: every turn is kept',()=>{
 const dated=(line,from)=>chat(line).map((x,i)=>x.role==='user'?{...x,at:from+i}:x);
 const cases=[
  ['q2 R','q1 a1 q2 a2 new','q2 R q1 a1 q2 a2 new',0], // the first question edited; R is its new reply
  ['ok Done. x R','ok Done. ok Done. x longer new','ok Done. x R ok Done. x longer new',2], // a later question edited
  ['thanks R','q1 a1 unsaved-q unsaved-a thanks','thanks R q1 a1 unsaved-q unsaved-a thanks',0], // turns of this tab that were never saved
 ];
 for(const [theirs,ours,kept,alike] of cases){
  assert.equal(texts(m.mergeTranscripts(chat(theirs),chat(ours))).join(' '),kept,'the merge alone');
  // The edited turn was sent later than any turn of this tab; the turns before it are the same ones.
  const stored=dated(theirs,1).map((x,i)=>i>=alike&&x.at?{...x,at:900}:x);
  assert.equal(texts(aligned(stored,dated(ours,1))).join(' '),kept,'aligned, by the time each message was sent');
 }
});
