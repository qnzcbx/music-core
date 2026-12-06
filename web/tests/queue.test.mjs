import { readFileSync } from 'node:fs';
import test from 'node:test';
import assert from 'node:assert/strict';
import {effectScope} from 'vue';
import {useQueue} from '../src/player/useQueue.ts';
import {decodePlayer} from '../src/player/player-persistence.ts';
import {trackIdentity} from '../src/utils/player-queue.ts';
const song=(id,providerId='kuwo')=>({id,identity:{providerId,platformId:id},title:'同名歌曲',artist:'歌手',album:'专辑',duration:10});
const local=fileId=>({kind:'local',fileId,id:JSON.stringify(['local',fileId]),title:'历史.mp3',artist:'',album:'',cover:null,duration:null});
test('空队列或无当前歌曲点击下一首立即播放，有当前歌曲时在正后方插入独立待播条目且不打断', async () => {
 const f=fixture(), q=f.queue;
 // 1. 空队列点击 playNext 立即添加并播放，只打开一次，且不残留手动待播标记
 assert.equal(q.playNext(song('1')),true);
 assert.equal(q.current.value,q.entries.value[0].key);
 assert.deepEqual(f.calls,['1']);
 assert.deepEqual(q.navigation.upNextKeys,[]);

 // 2. 原队列：[幻听(1, current), 晴天(2), 枫(3), 花海(4)]
 q.add(song('2'));
 q.add(song('3'));
 q.add(song('4'));
 q.position.value=5;

 // 对已有歌曲“花海(4)”点击下一首：保留原条目，在当前正后方新建独立待播条目
 assert.equal(q.playNext(song('4')),true);
 assert.equal(q.position.value,5);
 assert.deepEqual(q.entries.value.map(e=>e.track.platformId),['1','4','2','3','4']);
 assert.notEqual(q.entries.value[1].key,q.entries.value[4].key);
 assert.deepEqual(q.navigation.upNextKeys,[q.entries.value[1].key]);

 // 继续对“美人鱼(5)”点击下一首：插入当前正后方，后指定者优先
 assert.equal(q.playNext(song('5')),true);
 assert.deepEqual(q.entries.value.map(e=>e.track.platformId),['1','5','4','2','3','4']);
 const mermaidKey=q.entries.value[1].key;
 const huahaiUpNextKey=q.entries.value[2].key;
 assert.deepEqual(q.navigation.upNextKeys,[mermaidKey,huahaiUpNextKey]);

 // 也允许把当前正在播放的歌曲再次安排到下一首
 assert.equal(q.playNext(song('1')),true);
 const replayCurrentKey=q.entries.value[1].key;
 assert.notEqual(replayCurrentKey,q.current.value);
 assert.deepEqual(q.entries.value.map(e=>e.track.platformId),['1','1','5','4','2','3','4']);
 assert.deepEqual(q.navigation.upNextKeys,[replayCurrentKey,mermaidKey,huahaiUpNextKey]);
 assert.deepEqual(f.calls,['1']);

 // 单曲循环自动结束仍重播当前曲，手动下一首按手动待播顺序依次播放并逐个清除待播标记
 q.setMode('repeat_one');
 await q.advance(true);
 assert.equal(f.calls.at(-1),'1');
 await q.next();
 assert.equal(q.current.value,replayCurrentKey);
 assert.deepEqual(q.navigation.upNextKeys,[mermaidKey,huahaiUpNextKey]);
 await q.next();
 assert.equal(q.current.value,mermaidKey);
 assert.deepEqual(q.navigation.upNextKeys,[huahaiUpNextKey]);
 await q.next();
 assert.equal(q.current.value,huahaiUpNextKey);
 assert.deepEqual(q.navigation.upNextKeys,[]);
 // 手动待播播完后，顺序继续原本未播的 晴天(2) -> 枫(3) -> 原花海(4)
 q.setMode('order');
 await q.next();
 assert.equal(f.calls.at(-1),'2');
 await q.next();
 assert.equal(f.calls.at(-1),'3');
 await q.next();
 assert.equal(f.calls.at(-1),'4');

 // 3. 队列非空但 current 为空时，点击已有歌曲直接播放且不重复添加、不留待播标记
 await q.remove(q.current.value);
 assert.equal(q.current.value,null);
 const countBefore=q.entries.value.length;
 assert.equal(q.playNext(song('3')),true);
 assert.equal(q.entries.value.length,countBefore);
 assert.equal(q.currentSong.value.identity.platformId,'3');
 assert.equal(q.navigation.upNextKeys.length,0);
 f.close();
});

test('播放全部不污染手动待播标志，后续插入下一首与展示顺序及播完续接一致', async () => {
 const f=fixture(), q=f.queue;
 q.add(song('99'));
 await q.playAll([song('1'),song('2'),song('3')]);
 // 播放全部的普通条目不显示手动待播标志
 assert.deepEqual(q.entries.value.map(e=>e.track.platformId),['1','2','3','99']);
 assert.deepEqual(q.navigation.upNextKeys,[]);
 // 插入手动下一首 88 后，队列为 [1(current), 88(upNext), 2, 3, 99]
 assert.equal(q.playNext(song('88')),true);
 assert.deepEqual(q.entries.value.map(e=>e.track.platformId),['1','88','2','3','99']);
 assert.deepEqual(q.navigation.upNextKeys,[q.entries.value[1].key]);
 // 随机模式下手动下一首依然优先
 q.setMode('shuffle');
 await q.next();
 assert.equal(f.calls.at(-1),'88');
 assert.deepEqual(q.navigation.upNextKeys,[]);
 // 切回顺序播放后继续播 2 -> 3 -> 99，不跳过任何普通条目
 q.setMode('order');
 await q.next();
 assert.equal(f.calls.at(-1),'2');
 await q.next();
 assert.equal(f.calls.at(-1),'3');
 await q.next();
 assert.equal(f.calls.at(-1),'99');
 f.close();
});

test('先指定下一首再播放全部，按手动优先级播放后继续批量顺序', async () => {
  const f = fixture(), q = f.queue;
  try {
    await q.select(song('1'));
    q.add(song('4'));
    const normalD = q.key(song('4'));
    q.playNext(song('2'));
    q.playNext(song('4'));
    const [pendingD, pendingB] = q.navigation.upNextKeys;

    await q.playAll([song('3'), song('4'), song('5')]);
    for (let i = 0; i < 4; i++) await q.advance(true);
    assert.deepEqual(f.calls, ['1', '3', '4', '2', '4', '5']);
    assert.deepEqual(q.entries.value.map(entry => entry.key), [
      q.key(song('3')), pendingD, pendingB, normalD, q.key(song('5')), q.key(song('1')),
    ]);
  } finally {
    f.close();
  }
});

test('重复条目独立移除并通过 V4 保留手动待播', async () => {
 let raw=null;
 const storage={getItem:()=>raw,setItem:(_key,value)=>{raw=value;}};
 const f=fixture(storage), q=f.queue;
 await q.select(song('1'));
 q.add(song('2'));
 assert.equal(q.playNext(song('2')),true);
 const [firstKey,upNextDupKey,origDupKey]=q.entries.value.map(e=>e.key);
 assert.notEqual(upNextDupKey,origDupKey);
 // 移除重复待播条目时同步清理 upNextKeys，且不影响原条目
 await q.remove(upNextDupKey);
 assert.deepEqual(q.navigation.upNextKeys,[]);
 assert.deepEqual(q.entries.value.map(e=>e.key),[firstKey,origDupKey]);

 // 再次添加重复待播条目并刷新恢复，独立条目与手动待播状态均正确恢复
 assert.equal(q.playNext(song('2')),true);
 const dupKey2=q.entries.value[1].key;
 assert.ok(raw);
 f.close();

 const restored=fixture(storage);
 assert.deepEqual(restored.queue.entries.value.map(e=>e.key),[firstKey,dupKey2,origDupKey]);
 assert.deepEqual(restored.queue.navigation.upNextKeys,[dupKey2]);
 assert.equal(restored.queue.current.value,firstKey);
 restored.close();
});

test('V4 不为缺少条目 ID 的在线和本地记录补建 ID', () => {
  const restored = decodePlayer(JSON.stringify({
    schemaVersion: 4,
    queue: [
      { track: song('1').identity },
      { kind: 'local', fileId: 'a'.repeat(64) },
    ],
  }));
  assert.equal(restored.kind, 'valid');
  assert.deepEqual(restored.value.queue, []);
});

test('空队列下一首自动播放覆盖桌面本地歌曲、暂停加载不打断与清空队列防复活', async () => {
 const localId='b'.repeat(64);
 const localId2='c'.repeat(64);
 const opened=[];
 const scope=effectScope();
 let releaseFirst;
 const q=scope.run(()=>useQueue(
   row=>{
     opened.push(row.kind==='local'?row.fileId:row.identity?.platformId);
     if (row.kind==='local' && row.fileId===localId) return new Promise(r=>{releaseFirst=r;});
     return Promise.resolve();
   },
   async()=>{},
   ()=>true,
   ()=>0,
 ));
 // 普通 add 不触发自动播放
 q.add(local(localId2));
 assert.deepEqual(opened,[]);
 // 队列非空但 current 为空，对本地歌曲点击 playNext 立即播放
 assert.equal(q.playNext(local(localId)),true);
 assert.deepEqual(opened,[localId]);
 assert.deepEqual(q.navigation.upNextKeys,[]);
 // 正在加载中点击另一首本地歌曲不打断当前加载，在正后方插入独立手动待播条目
 assert.equal(q.playNext(local(localId2)),true);
 assert.deepEqual(opened,[localId]);
 assert.equal(q.entries.value.length,3);
 assert.equal(q.navigation.upNextKeys.length,1);
 // 清空队列后旧异步打开完成不会恢复已清空歌曲或提交错误历史
 await q.clear();
 releaseFirst();
 await Promise.resolve();
 await Promise.resolve();
 assert.equal(q.current.value,null);
 assert.deepEqual(q.entries.value,[]);
 assert.deepEqual(q.navigation.history,[]);
 scope.stop();
});

test('批量播放完整集合，保留旧条目并只打开首曲', async () => {
 const f=fixture(), q=f.queue;
 q.add(song('999'));
 q.add(song('2'));
 const rows=Array.from({length:205},(_,i)=>song(String(i+1)));
 const result=await q.playAll(rows);
 assert.equal(result.skipped,6);
 assert.equal(q.entries.value.length,200);
 assert.deepEqual(f.calls,['1']);
 assert.ok(q.entries.value.some(e=>e.key===q.key(song('999'))));
 await q.next();
 assert.equal(f.calls.at(-1),'2');
 assert.equal(q.playNext(song('555')),false);
 f.close();
});
function fixture(storage,open=async()=>{}) {
 const scope=effectScope(),calls=[],stops=[];
 const queue=scope.run(()=>useQueue(async row=>{calls.push(row.identity?.platformId);await open(row);},async()=>{stops.push(true);},()=>true,()=>0,storage));
 return {queue,calls,stops,close:()=>scope.stop()};
}

test('本地身份与在线不碰撞，同文件去重，队列直接交还本地条目',async()=>{
 const scope=effectScope(),opened=[];
 const q=scope.run(()=>useQueue(async row=>opened.push(row),async()=>{},()=>true,()=>0));
 q.add(song('123'));q.add(local('123'));q.add(local('123'));assert.equal(q.entries.value.length,2);
 await q.select(local('123'));assert.equal(opened[0].kind,'local');assert.equal(opened[0].fileId,'123');assert.equal(opened[0].artist,'');
 assert.equal('identity' in opened[0],false);scope.stop();
});

test('混合队列复用四种模式与历史，删除其他文件不中断，删除当前文件停止',async()=>{
 const scope=effectScope(),opened=[],stopped=[];
 const q=scope.run(()=>useQueue(async row=>opened.push(row.id),async()=>{stopped.push(true)},()=>true,()=>0));
 await q.select(local('a'));q.add(song('123'));q.add(local('b'));
 await q.next();assert.equal(q.current.value,JSON.stringify(['kuwo','123']));await q.previous();assert.equal(q.current.value,JSON.stringify(['local','a']));
 for(const mode of ['repeat_all','repeat_one','shuffle','order']){q.setMode(mode);await q.next();assert.ok(q.entries.value.some(e=>e.key===q.current.value));}
 await q.select(local('a'));await q.remove(JSON.stringify(['local','b']));assert.equal(stopped.length,0);
 await q.remove(JSON.stringify(['local','a']));assert.equal(q.current.value,null);assert.equal(stopped.length,1);scope.stop();
});

test('无效本地文件 ID 不写入快照，在线队列重载兼容',async()=>{
 let value=null;const storage={getItem:()=>value,setItem:(_key,text)=>{value=text}};
 const f=fixture(storage);f.queue.add(song('11'));await f.queue.select(local('file-id'));
 assert.ok(value);assert.equal(value.includes('file-id'),false);assert.equal(value.includes('/stream'),false);
 const next=fixture(storage);assert.equal(next.queue.entries.value.length,1);assert.equal(next.queue.entries.value[0].track.platformId,'11');assert.equal(next.queue.current.value,null);
 f.close();next.close();
});

test('稳定本地文件 ID、混合队列、模式和进度恢复但不打开媒体，清空后不复活',async()=>{
 let raw=null;const storage={getItem:()=>raw,setItem:(_key,value)=>{raw=value;}};
 const f=fixture(storage),fileId='a'.repeat(64);
 f.queue.add(song('11'));await f.queue.select({...local(fileId),duration:123});
 f.queue.position.value=37.5;f.queue.setMode('repeat_all');
 const restored=fixture(storage);
 assert.equal(restored.queue.currentSong.value.fileId,fileId);
 assert.equal(restored.queue.currentSong.value.duration,123);
 assert.equal(restored.queue.position.value,37.5);
 assert.equal(restored.queue.navigation.mode,'repeat_all');
 assert.equal(restored.queue.entries.value.length,2);assert.deepEqual(restored.calls,[]);
 await restored.queue.select(song('11'));assert.equal(restored.queue.position.value,0);
 await restored.queue.clear();const empty=fixture(storage);
 assert.equal(empty.queue.currentSong.value,null);assert.deepEqual(empty.queue.entries.value,[]);
 f.close();restored.close();empty.close();
});

test('V4 快照非法进度归零，身份与元数据显式投影',()=>{
 for(const position of ['60',null,-1,-10,86401]){
   const value=decodePlayer(JSON.stringify({schemaVersion:4,position}));
   assert.equal(value.kind,'valid');
   assert.equal(value.value.position,0);
   assert.equal('settings' in value.value, false);
 }
 for(const query of ['token=secret','Authorization=secret','signature=secret']){
   let raw;const f=fixture({getItem:()=>null,setItem:(_key,value)=>{raw=value;}});
   f.queue.add({...song('12'),cover:`https://example.test/a.jpg?${query}`,streamUrl:'secret',lease:'secret'});
   assert.equal(raw.includes('secret'),false);f.close();
 }
});
test('稳定身份去重、同名不同版本保留，添加不解析',()=>{
 const f=fixture();f.queue.add(song('1'));f.queue.add(song('1'));f.queue.add(song('2'));f.queue.add(song('1','netease'));
 assert.equal(f.queue.entries.value.length,3);assert.deepEqual(f.calls,[]);f.close();
});
test('顺序、实际历史上一首、下一首、末尾停止，模式切换不解析',async()=>{
 const f=fixture(),q=f.queue;q.add(song('2'));await q.select(song('1'));q.add(song('3'));
 await q.next();assert.equal(f.calls.at(-1),'3');await q.previous();assert.equal(f.calls.at(-1),'1');await q.next();assert.equal(f.calls.at(-1),'3');
 await q.advance(true);assert.equal(f.calls.length,4);assert.equal(q.hasNext.value,false);
 q.setMode('repeat_all');assert.equal(f.calls.length,4);await q.advance(true);assert.equal(f.calls.at(-1),'2');
 q.setMode('repeat_one');await q.next();assert.equal(f.calls.at(-1),'1');f.close();
});
test('可注入随机源、不立即重复、上一首沿实际随机历史返回',async()=>{
 const f=fixture(),q=f.queue;await q.select(song('1'));q.add(song('2'));q.add(song('3'));q.setMode('shuffle');
 await q.next();const second=q.current.value;assert.notEqual(second,q.entries.value[0].key);
 await q.next();assert.notEqual(q.current.value,second);await q.previous();assert.equal(q.current.value,second);
 await q.next();assert.deepEqual(f.calls,['1','3','2','3','2']);f.close();
});
test('清空待播保持当前音频；移除非当前不停止，移除当前停止',async()=>{
 const f=fixture(),q=f.queue;await q.select(song('1'));q.add(song('2'));await q.remove(q.key(song('2')));assert.equal(f.stops.length,0);
 q.add(song('3'));q.clearPending();assert.equal(q.entries.value.length,1);assert.equal(f.stops.length,0);
 await q.remove(q.current.value);assert.equal(q.current.value,null);assert.equal(f.stops.length,1);f.close();
});
test('安全持久化、刷新仅恢复展示，损坏及未知版本存储忽略',async()=>{
 let raw=null;const storage={getItem:()=>raw,setItem:(_key,value)=>{raw=value;}};
 const f=fixture(storage);await f.queue.select({...song('1'),streamUrl:'secret',token:'secret',cover:'https://x.test/a.jpg?access_token=secret'});f.queue.setMode('shuffle');
 f.queue.entries.value[0].resolved={playbackId:'secret',streamUrl:'secret',lease:'secret'};
 f.queue.setMode('order');
 f.queue.setMode('shuffle');
 assert.ok(!raw.includes('secret'));f.close();const restored=fixture(storage);
 assert.equal(restored.queue.entries.value.length,1);assert.equal(restored.queue.navigation.mode,'shuffle');assert.deepEqual(restored.calls,[]);restored.close();
 for(raw of ['{bad','{"schemaVersion":999}',null]){const invalid=fixture(storage);assert.equal(invalid.queue.entries.value.length,0);invalid.close();}
});
test('快速切歌和旧打开晚到不提交错误历史',async()=>{
 let finish;const f=fixture(undefined,row=>row.identity?.platformId==='2'?new Promise(resolve=>{finish=resolve;}):Promise.resolve());const q=f.queue;
 await q.select(song('1'));q.add(song('2'));q.add(song('3'));const late=q.next();await q.next();finish();await late;
 assert.equal(q.current.value,q.key(song('3')));assert.deepEqual(q.navigation.history,[q.key(song('1')),q.key(song('3'))]);f.close();
});
test('清空整个队列在打开中停止，旧请求晚到不能恢复队列或历史',async()=>{
 let release,raw;const storage={getItem:()=>null,setItem:(_key,value)=>{raw=value;}};
 const f=fixture(storage,()=>new Promise(resolve=>{release=resolve;}));const opening=f.queue.select(song('1'));
 await f.queue.clear();assert.equal(f.stops.length,1);assert.equal(f.queue.current.value,null);assert.deepEqual(f.queue.entries.value,[]);
 release();await opening;assert.deepEqual(f.queue.navigation.history,[]);assert.deepEqual(JSON.parse(raw).queue,[]);f.close();
});

test('online queue discards expired desktop relay URLs but preserves the track and stable cover',()=>{
 let raw;const f=fixture({getItem:()=>null,setItem:(_key,value)=>{raw=value;}});
 const stale='http://127.0.0.1:4321/covers/0123456789abcdef0123456789abcdef';
 const cached='http://127.0.0.1:4321/cached-covers/'+'a'.repeat(64);
 const stable='https://y.gtimg.cn/music/photo_new/T002R500x500M000000lqMaM0HR7AF.jpg';
 f.queue.add({...song('12'),cover:stale});f.queue.add({...song('13'),cover:stable});
 f.queue.add({...song('14'),cover:cached});
 assert.equal(raw.includes(stale),false);
 assert.equal(raw.includes(cached),false);
 const old=JSON.parse(raw);old.queue[0].metadata.cover=stale;old.queue[2].metadata.cover=cached;
 const restored=decodePlayer(JSON.stringify(old)).value.queue;
 assert.deepEqual(restored.map(row=>[row.track.platformId,row.metadata.cover]),[['12',null],['13',stable],['14',null]]);
 f.close();
});

test('仅 V4 恢复现有队列、优先待播顺序和当前位置', async () => {
  let raw = null;
  const storage = { getItem: () => raw, setItem: (_key, value) => { raw = value; } };
  const current = fixture(storage);
  const queue = current.queue;
  await queue.select(song('1'));
  queue.add(song('3'));
  queue.add(song('2'));
  queue.navigation.upNextKeys = [queue.key(song('3'))];
  queue.setMode('repeat_all');
  queue.position.value = 42;
  const snapshot = JSON.parse(raw);
  current.close();

  for (const schemaVersion of [1, 2, 3, 999, 4]) {
    raw = JSON.stringify({ ...snapshot, schemaVersion });
    const restored = fixture(storage);
    assert.deepEqual(restored.calls, []);
    if (schemaVersion === 4) {
      assert.deepEqual(restored.queue.entries.value.map(entry => entry.track.platformId), ['1', '3', '2']);
      assert.deepEqual(restored.queue.navigation.upNextKeys, [queue.key(song('3'))]);
      assert.equal(restored.queue.current.value, queue.key(song('1')));
      assert.equal(restored.queue.navigation.mode, 'repeat_all');
      assert.equal(restored.queue.position.value, 42);
    } else {
      assert.deepEqual(restored.queue.entries.value, []);
      assert.equal(restored.queue.current.value, null);
      assert.equal(restored.queue.navigation.mode, 'order');
      assert.equal(restored.queue.position.value, 0);
    }
    restored.close();
  }
});

test('来源和队列解码使用共享身份样本，展示字段无权替换正式身份', () => {
  const samples = JSON.parse(readFileSync(new URL('../../tests/fixtures/contracts/identity.json', import.meta.url), 'utf8'));
  for (const {identity, valid} of samples) {
    const candidate = { identity, source: 'kuwo', platformId: '001', mid: '123' };
    if (valid) assert.deepEqual(trackIdentity(candidate), identity);
    else assert.throws(() => trackIdentity(candidate));
    const restored = decodePlayer(JSON.stringify({ schemaVersion: 4, queue: [{ key: 'q:track', track: identity }] }));
    assert.equal(restored.kind, 'valid');
    assert.equal(restored.value.queue.length, Number(valid));
  }
});
