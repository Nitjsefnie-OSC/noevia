const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm'),ts=require('typescript');
const m={};vm.runInNewContext(ts.transpileModule(fs.readFileSync(path.join(__dirname,'../../src/shared/transcript-merge.ts'),'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS}}).outputText,{exports:m});
const u=(c)=>({role:'user',content:c}),a=(c)=>({role:'assistant',content:c});
test('a newer copy that extends the other wins without duplication',()=>{
 assert.deepEqual([...m.mergeTranscripts([u('q')],[u('q'),a('x')]).map(x=>x.content)],['q','x']);
 assert.deepEqual([...m.mergeTranscripts([u('q'),a('x')],[u('q')]).map(x=>x.content)],['q','x']);
});
test('diverged copies keep the shared start, then the other device’s turns; our answer stays with its question',()=>{
 const theirs=[u('q'),a('laptop answer'),u('laptop follow-up')];
 const ours=[u('q'),a('phone answer')];
 const out=m.mergeTranscripts(theirs,ours);
 assert.deepEqual([...out.map(x=>x.content)],['q','laptop answer','laptop follow-up']);
 assert.deepEqual([...out[0].answers.map(x=>x.content)],['laptop answer','phone answer']);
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
const plain=(x)=>JSON.parse(JSON.stringify(x));
const va=(...t)=>t.map(content=>({content}));
// What a save does in a chat with an archive (chat-streams.ts): what the server once had is left out at the start.
const archived=(theirs,ours,had=()=>true)=>plain(m.mergeTranscripts(theirs,ours,{gone:had}));
test('#4581: a server copy whose oldest messages were archived is followed by what only this tab has',()=>{
 const whole=chat('q1 a1 q2 a2 q3 a3'),ours=[...whole,{...u('new'),mid:'n'}],had=(e)=>e.content!=='new';
 assert.deepEqual(texts(archived(whole.slice(2),ours,had)),['q2','a2','q3','a3','new']);
 assert.deepEqual(texts(archived(whole.slice(3),ours,had)),['a2','q3','a3','new'],'the server copy may start with a reply');
 assert.deepEqual(texts(archived([...whole.slice(3),{...u('laptop'),mid:'l'},a('laptop answer')],ours,had)),['a2','q3','a3','laptop','laptop answer','new'],'the other device wrote on after the archiving');
 assert.deepEqual(texts(archived(whole.slice(3),ours.slice(1),had)),['a2','q3','a3','new']);
 assert.deepEqual(texts(archived([{...u('laptop'),mid:'l'}],ours,had)),['laptop','new'],'nothing this tab shows is left at the server');
 assert.deepEqual(texts(archived([{...u('laptop'),mid:'l'}],ours,()=>false)),['laptop','q1','a1','q2','a2','q3','a3','new'],'and nothing it may never have had is left out');
});
test('#4581: repeated messages where the archiving cut do not hide where the server copy begins',()=>{
 const whole=chat('ok Done. ok Done. ok Done. x y'),ours=[...whole,{...u('new'),mid:'n'}],had=(e)=>e.content!=='new';
 for(const cut of [2,4]) assert.deepEqual(texts(archived(whole.slice(cut),ours,had)),[...texts(whole.slice(cut)),'new'],`cut ${cut}`);
});
test('#4581: whether the start is missing at the server, for the question about its archive',()=>{
 const whole=chat('q1 a1 q2 a2'),had=(...t)=>(e)=>t.includes(e.content);
 assert.equal(m.lacksStart(whole.slice(2),whole,had('q1','q2')),true);
 assert.equal(m.lacksStart(whole.slice(2),whole,had('q2')),false,'q1 was never saved');
 assert.equal(m.lacksStart(whole,[...whole,u('new')],had('q1','q2')),false);
});
test('#4581: the answers and versions of a shared turn are joined where the shortened copy holds it',()=>{
 const turn=(answer,version)=>({...u('q2'),answers:va(answer,'a2'),answer:1,branches:[{content:version},{content:'q2'}],branch:1});
 const out=archived([turn('laptop answer','laptop version'),a('a2')],[u('q1'),a('a1'),turn('phone answer','phone version'),a('a2'),{...u('new'),mid:'n'}],(e)=>e.content!=='new');
 assert.deepEqual(texts(out),['q2','a2','new']);
 assert.deepEqual(texts(out[0].answers).sort(),['a2','laptop answer','phone answer']);
 assert.deepEqual(texts(out[0].branches).sort(),['laptop version','phone version','q2']);
});
test('messages are told apart by their mark or the time they were sent, never by their text alone',()=>{
 const q=(content,mid,at)=>({...u(content),...(mid?{mid}:{}),...(at?{at}:{})});
 for(const [x,y] of [[q('ok','m1'),q('ok','m2')],[q('ok',null,1),q('ok',null,2)],[q('ok',null,1),q('ok','m1',2)]]) assert.deepEqual(texts(m.mergeTranscripts([x,a('one')],[y,a('two')])),['ok','one','ok','two']);
 // The same message: marked, dated, sent again by Regenerate, or saved by a page that does not know marks yet.
 for(const [x,y] of [[q('ok','m1'),q('ok','m1',9)],[q('ok',null,1),q('ok',null,1)],[q('ok',null,1),q('ok','t1',9)],[q('ok',null,5),q('ok','m1',5)]]) assert.deepEqual(texts(m.mergeTranscripts([x,a('one')],[y,a('one')])),['ok','one']);
 assert.equal(m.keptMark(q('ok',null,1)),'t1');assert.equal(m.keptMark(q('ok','m1',1)),'m1');assert.equal(m.markOf({...u('ok'),mid:m.keptMark(u('ok')),at:9}),undefined);
});
test('a version keeps the names of its files, and a long chat merges at once',()=>{
 const q=(c,mid,x)=>({...u(c),mid,...x});
 const out=plain(m.mergeTranscripts([q('new','b',{files:['b.txt'],branches:[{content:'old',mid:'a',files:['a.txt'],tail:[a('x')]},{content:'new',mid:'b',files:['b.txt'],tail:[]}],branch:1})],[q('old','a',{files:['a.txt']}),a('x'),q('next','n')]));
 assert.deepEqual(out[0].branches.map(b=>[b.content,b.files]),[['old',['a.txt']],['new',['b.txt']]]);
 for(const dated of [true,false]){
  const long=Array.from({length:5000},(_,i)=>i%2?a(`answer ${i}`):{...u(i%10?`q ${i}`:'ok'),...(dated?{at:i+1}:{})});
  const start=performance.now(),merged=m.mergeTranscripts([...long,q('laptop','l')],[...long,q('phone','p')]);
  assert.deepEqual(texts(merged.slice(-2)),['laptop','phone']);assert.equal(merged.length,5002);
  assert.ok(performance.now()-start<1000,`${Math.round(performance.now()-start)} ms for 5,000 messages`);
 }
});
test('merging a copy that is in already changes nothing',()=>{
 const q=(content,mid,x)=>({...u(content),mid,...x});
 const theirs=[q('q1','1',{answers:va('a1','b1'),answer:0}),a('a1'),q('e2','2b',{branches:[{content:'q2',mid:'2',tail:[a('a2')]},{content:'e2',mid:'2b',tail:[a('x2')]}],branch:1}),a('x2')];
 const ours=[q('q1','1',{answers:va('a1','c1'),answer:1}),a('c1'),q('q2','2'),a('a2'),q('q3','3')];
 const once=m.mergeTranscripts(theirs,ours);
 for(const again of [theirs,ours,once]) assert.deepEqual(plain(m.mergeTranscripts(again,once)),plain(once));
 assert.deepEqual(texts(once),['q1','c1','q2','a2','q3']);
 assert.deepEqual(plain(once[2].branches.map(b=>[b.content,texts(b.tail)])),[['q2',[]],['e2',['x2']]]);
 assert.deepEqual(texts(once.slice(3)),['a2','q3'],'what followed the shown version is the chat itself');
});
test('#4639: the pointer of a merged turn names the answer that is shown, and no answer is dropped',()=>{
 const long='a long old answer';
 const cases=[
  ['the other device regenerated a shorter one',[{...u('q'),answers:va(long,'new'),answer:1},a('new')],[u('q'),a(long),u('next')],[long,'new'],long],
  ['a reply the server appended',[{...u('q'),answers:va(long),answer:1},a('new')],[u('q'),a(long),u('next')],[long,'new'],long],
  ['this tab regenerated, the other one went on',[u('q'),a(long),{...u('e'),mid:'e'},a('re')],[{...u('q'),answers:va(long),answer:1},a('new'),{...u('next'),mid:'n'}],[long,'new'],'new'],
  ['another answer chosen here, a message without a reply there',[{...u('q'),answers:va(long,'new'),answer:1},a('new'),{...u('e'),mid:'e'}],[{...u('q'),answers:va(long,'new'),answer:0},a(long),{...u('next'),mid:'n'}],[long,'new'],long],
  ['two devices regenerated',[{...u('q'),answers:va(long,'laptop'),answer:1},a('laptop')],[{...u('q'),answers:va(long,'phone one'),answer:1},a('phone one')],[long,'laptop','phone one'],'phone one'],
 ];
 for(const [what,theirs,ours,answers,shown] of cases){
  const out=plain(m.mergeTranscripts(theirs,ours));
  assert.deepEqual(texts(out.slice(1)).filter(c=>answers.includes(c)),[shown],`${what}: no answer under another message`);
  assert.deepEqual(out[0].answers.map(x=>x.content).sort(),[...answers].sort(),what);
  assert.equal(out[1].content,shown,what);assert.equal(out[0].answers[out[0].answer].content,shown,what);
 }
});
test('a new answer on its way: the old one does not come back in its place, so the server can add the reply behind its message',()=>{
 const waiting={...u('q'),mid:'q',at:9,answers:va('old'),answer:1},before=[{...u('q'),mid:'q',at:1},a('old')];
 for(const out of [m.mergeTranscripts(before,[waiting]),m.mergeTranscripts([waiting],before)].map(plain)){assert.deepEqual(texts(out),['q']);assert.deepEqual(texts(out[0].answers),['old']);assert.equal(out[0].answer,1);}
 const live=a('');assert.deepEqual(texts(m.mergeTranscripts(before,[waiting,live],{live})),['q','']);
 // Its words are still coming, so it is not taken for the server's finished copy of it either.
 const sent={...u('q2'),mid:'q2',at:3};assert.equal(m.mergeTranscripts([sent,a('all of it')],[sent,live],{live})[1],live);
 // The same message sent once more after a reply that was cut short.
 assert.deepEqual(texts(m.mergeTranscripts([{...u('q'),mid:'q',at:1},{...a('par'),stopped:true}],[{...u('q'),mid:'q',at:9}])),['q']);
});
test('a message sent again keeps its later time, whichever copy has it, so the server still finds it for the reply it keeps',()=>{
 const before=[{...u('q'),mid:'q',at:1},a('old')],again=[{...u('q'),mid:'q',at:9,answers:va('old'),answer:1}];
 for(const x of [{},{branches:[{content:'q0',mid:'q0',tail:[]},{content:'q',mid:'q',tail:[]}],branch:1}]){const with_=(l)=>[{...l[0],...x},...l.slice(1)];
  for(const out of [m.mergeTranscripts(with_(before),with_(again)),m.mergeTranscripts(with_(again),with_(before))]) assert.equal(out[0].at,9);}
});
test('a version stored while it waited for a new answer still shows one when it is chosen again',()=>{
 const q={...u('q'),mid:'q',at:9,answers:va('a1','a2')},e=(tail,x)=>[{...u('e'),mid:'e',branches:[{content:'q',mid:'q',at:9,answers:va('a1','a2'),answer:2,tail},{content:'e',mid:'e',tail:[]}],branch:1,...x},a('ae')];
 const ours=[{...q,answer:0,branches:[{content:'q',mid:'q',at:9,answers:va('a1','a2'),answer:0,tail:[]},{content:'e',mid:'e',tail:[a('ae')]}],branch:0},a('a1')];
 const out=plain(m.mergeTranscripts(e([]),ours));
 assert.deepEqual(texts(out),['q','a1']);assert.equal(out[0].answer,0);
});
test('#4639: a failed, empty or cut-off copy of the shown reply is no answer of its own',()=>{
 const q={...u('q'),answers:va('old'),answer:1};
 for(const left of [{...a('par'),failure:'Lost.'},a(''),{...a('partial answer and more'),interrupted:true}]){
  const out=plain(m.mergeTranscripts([q,left],[q,{...a('partial answer'),stopped:true}]));
  assert.equal(out[1].content,'partial answer');assert.deepEqual(out[0].answers.map(x=>x.content),['old','partial answer']);assert.equal(out[0].answer,1);
 }
});

// Chats of any kind, made by a small random generator with a fixed seed: marks and times that stand more than once (a chat that was copied, restored or
// imported), messages with neither, the same texts again, answers, versions within versions, two replies in a row, records of changes, a start without its question.
function chats(seed){
 let x=seed;const rnd=(n)=>{x=(x*1103515245+12345)%2147483648;return Math.floor(x/65536)%n;};
 const reply=()=>rnd(6)===0?{role:'assistant',content:'',toolCalls:[{name:`w${rnd(3)}`,applied:true}],paused:{reason:'stopped',applied:1}}:{...a(`r${rnd(5)}`),...(rnd(7)?{}:{stopped:true}),...(rnd(9)?{}:{at:rnd(4)+1})};
 const replies=()=>Array.from({length:[1,1,1,1,0,2][rnd(6)]},reply);
 const turns=(n,deep)=>{
  const out=[];
  for(let i=0;i<n;i++){
   const e={...u(`q${rnd(5)}`),...(rnd(3)?{mid:`m${rnd(4)}`}:{}),...(rnd(3)?{at:rnd(4)+1}:{}),...(rnd(8)?{}:{files:['f.txt']})};
   const answered=replies();
   if(!rnd(4)&&answered.length===1&&answered[0].content){e.answers=[{content:`r${rnd(5)}`},{content:answered[0].content}];e.answer=1;}
   out.push(e,...answered);
   if(deep&&!rnd(5)) e.branches=[{content:`q${rnd(5)}`,...(rnd(2)?{mid:`m${rnd(4)}`}:{}),tail:sync([...replies(),...turns(rnd(3),false)])},{content:e.content}],e.branch=1;
  }
  return out;
 };
 return {rnd,make:()=>sync([...(rnd(5)?[]:[reply()]),...turns(rnd(7),true)])};
}
/** The stored copy of the version shown, as a save writes it. */
function sync(list){
 return list.map(e=>{if(!e.branches)return e;const {role,branches,branch,...rest}=e;return {...e,branches:branches.map((b,n)=>n===branch?{...rest,tail:[]}:b)};});
}
const copy=(x)=>structuredClone(x);
test('#4581: a message that was never saved is no part of the archive, also when it stands in a version not shown',()=>{
 const q=(c,mid,x)=>({...u(c),mid,...x});
 const had=new Map([['q1b',['a1']],['q1',['a0']]]);
 const gone=(e,texts)=>had.has(e.content)&&texts.every(t=>had.get(e.content).includes(t));
 const turn=(tail)=>q('q1','1',{branches:[{content:'q1',mid:'1',tail:[a('a0')]},{content:'q1b',mid:'1b',tail}],branch:0});
 const theirs=[q('later','l'),a('la')];
 assert.deepEqual(texts(m.mergeTranscripts(theirs,[turn([a('a1')]),a('a0')],{gone})),['later','la'],'the whole turn is in the archive');
 for(const tail of [[a('a1'),q('never saved','n')],[a('a1 anew')]]){
  const out=plain(m.mergeTranscripts(theirs,[turn(tail),a('a0')],{gone}));
  assert.deepEqual(texts(out.find(e=>e.branches).branches[1].tail),texts(tail));
 }
});
test('the record of what a replaced reply had changed stays behind its message, once, and does not bring the reply back',()=>{
 const rec=(name)=>({...a(''),toolCalls:[{name,applied:true}],paused:{reason:'stopped',applied:1}}),did=(c,name)=>({...a(c),toolCalls:[{name,applied:true}]});
 const q={...u('q'),mid:'q'};
 // Regenerate keeps the message with the record and sends it again.
 const again=[q,rec('w'),{...u('q'),mid:'q2',answers:[{content:'done'}],answer:1},a('done anew')];
 for(const out of [m.mergeTranscripts([q,did('done','w')],again),m.mergeTranscripts(again,[q,did('done','w')])]) assert.deepEqual(plain(out),plain(again));
 // All that a cut-off reply left here, and the server's copy of that reply.
 assert.deepEqual(plain(m.mergeTranscripts([q,did('half','w')],[q,rec('w')])),plain([q,did('half','w')]));
 assert.equal(m.mergeTranscripts([q,a('x'),rec('w1')],[q,a('x'),rec('w2')]).length,4,'two changes are two');
});
test('merging a chat with itself changes nothing, whatever stands in it',()=>{
 for(let seed=1;seed<=4000;seed++){
  const chat=chats(seed).make();
  assert.deepEqual(plain(m.mergeTranscripts(copy(chat),copy(chat))),plain(chat),`chat ${seed}`);
  // A new message in one copy, or in both: what was there stays as it was, and the new ones come once.
  const [x,y]=['x','y'].map(c=>({...u(`new ${c}`),mid:`new ${c}`,at:99}));
  const more=(...e)=>sync(copy([...chat,...e]));
  for(const [theirs,ours,want] of [[chat,more(x),more(x)],[more(x),chat,more(x)],[more(x),more(x,a('ok')),more(x,a('ok'))],[more(x),more(y),more(x,y)],[more(x,a('ok')),more(y),more(x,a('ok'),y)]])
   assert.deepEqual(plain(m.mergeTranscripts(copy(theirs),copy(ours))),plain(want),`chat ${seed} with new messages`);
 }
});
test('two ways one chat went on: merged once, either of them again changes nothing; and no two chats ever keep growing',()=>{
 const size=(l)=>JSON.stringify(l).length;
 for(let seed=1;seed<=3000;seed++){
  const g=chats(seed),x=g.make(),cut=g.rnd(x.length+1);let n=100;
  const on=g.make().filter((e,i)=>i||e.role==='user').map(e=>{const {branches,branch,...rest}=e;return e.role==='user'?{...rest,mid:`y${++n}`,at:n}:rest;});
  const y=sync(copy([...x.slice(0,cut),...on]));
  const once=plain(m.mergeTranscripts(copy(x),copy(y)));
  for(const again of [x,y,once]) assert.equal(size(m.mergeTranscripts(copy(again),copy(once))),size(once),`chat ${seed}`);
  // Two chats that have nothing to do with each other but share marks by accident.
  const z=g.make(),sizes=[];let c=m.mergeTranscripts(copy(x),copy(z));
  for(let i=0;i<8;i++){c=m.mergeTranscripts(copy(i%2?z:x),copy(c));sizes.push(size(c));}
  assert.ok(sizes[7]<=sizes[3],`chat ${seed} keeps growing: ${sizes}`);
 }
});
