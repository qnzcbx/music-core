"""QQ 平台 RPC 与已启用的备用路线编排。"""
import asyncio
import json
import math
import re
from email.utils import parsedate_to_datetime
from http.cookies import SimpleCookie
from secrets import randbelow
from time import monotonic, time
from urllib.parse import urljoin,urlsplit
from uuid import uuid4
import httpx
from pydantic import ValidationError
from app.models import TrackIdentity,SongCandidate,SearchPage,ResolveOptions,ResolvedMedia,MediaRepresentation
from app.download_quality import requested, qualify
from app.core.errors import CoreError,ErrorCode,may_try_another_route
from app.core.media_probe import QQ_ENCRYPTED_SUFFIXES
from .qq_resolvers import UnsupportedRouteFormat,check_access

ENDPOINT='https://u.y.qq.com/cgi-bin/musicu.fcg'
SEARCH_URL='https://c.y.qq.com/soso/fcgi-bin/client_search_cp'
VKEYS_SEARCH_URL='https://api.vkeys.cn/v2/music/tencent/search/song'
VKEY_MODULE='music.vkey.GetVkey'

SEARCH_ROUTE_TIMEOUTS={'classic':6,'vkeys':7}
SEARCH_RERACE_INTERVAL=24*3600.0
DEFAULT_RATE_LIMIT_COOLDOWN=5.0
SEARCH_RETRYABLE_CODES=(
    ErrorCode.UPSTREAM_FAILURE,
    ErrorCode.UPSTREAM_TIMEOUT,
    ErrorCode.UPSTREAM_INVALID_RESPONSE,
    ErrorCode.PROVIDER_CONTEXT_REJECTED,
)


def parse_retry_after(header_value: str | None) -> float | None:
    if not isinstance(header_value,str) or not header_value.strip():
        return None
    raw=header_value.strip()
    if raw.isdigit():
        return min(3600.0,max(0.0,float(int(raw))))
    try:
        target=parsedate_to_datetime(raw)
        if target is None:
            return None
        delta=target.timestamp()-time()
        return min(3600.0,max(0.0,delta))
    except (TypeError,ValueError,OverflowError):
        return None


def _error_priority(error: CoreError) -> int:
    # 双路线均失败时，优先保留明确权限拒绝和限流，不统一覆盖为 upstream_failure。
    if error.code==ErrorCode.ACCESS_DENIED:
        return 4 if getattr(error,'platform_restricted',False) else 3
    if error.code==ErrorCode.UPSTREAM_RATE_LIMITED:
        return 2
    if error.code==ErrorCode.UPSTREAM_TIMEOUT:
        return 1
    return 0


def _pick_combined_error(first: CoreError, second: CoreError) -> CoreError:
    return first if _error_priority(first)>=_error_priority(second) else second
ALBUM_COVER_RE=re.compile(r'^/music/photo_new/T002R\d+x\d+M000([A-Za-z0-9]{1,64})\.jpg$')
DURATION_RE=re.compile(r'^(?:(\d+)小时)?(?:(\d+)分)?(?:(\d+)秒)?$')


def album_cover_url(album_mid: str | None) -> str | None:
    # 仅在存在合法专辑 MID 时构造固定 CDN 封面，避免透传第三方或非白名单封面地址。
    if isinstance(album_mid,str) and re.fullmatch(r'[A-Za-z0-9]{1,64}',album_mid):
        return f'https://y.gtimg.cn/music/photo_new/T002R500x500M000{album_mid}.jpg'
    return None


def parse_vkeys_cover(raw_cover: object) -> str | None:
    if not isinstance(raw_cover,str):
        return None
    try:
        parsed=urlsplit(raw_cover)
    except ValueError:
        return None
    if parsed.scheme not in ('http','https') or parsed.hostname not in ('y.qq.com','y.gtimg.cn'):
        return None
    match=ALBUM_COVER_RE.fullmatch(parsed.path)
    return album_cover_url(match.group(1)) if match else None


def parse_vkeys_duration(value: object) -> int | None:
    if isinstance(value,bool):
        return None
    if isinstance(value,(int,float)) and math.isfinite(value) and value>=0:
        return int(value)
    if not isinstance(value,str):
        return None
    text=value.strip()
    if not text:
        return None
    match=DURATION_RE.fullmatch(text)
    if not match or not any(match.groups()):
        return None
    hours,minutes,seconds=(int(part) if part else 0 for part in match.groups())
    return hours*3600+minutes*60+seconds


def candidate_from(raw: dict) -> SongCandidate | None:
    mid=raw.get('mid') or raw.get('songmid')
    title=raw.get('title') or raw.get('songname') or raw.get('name')
    if not isinstance(mid,str) or not isinstance(title,str):return None
    album=raw.get('album') if isinstance(raw.get('album'),dict) else {}
    singers=raw.get('singer') if isinstance(raw.get('singer'),list) else []
    cover=album_cover_url(album.get('mid') or raw.get('albummid'))
    duration=raw.get('interval')
    if isinstance(duration,bool) or not isinstance(duration,(int,float)) or not math.isfinite(duration) or duration<0:duration=None
    try:
        return SongCandidate(identity=TrackIdentity(providerId='qq',platformId=mid),title=title,
            artists=tuple(s['name'] for s in singers if isinstance(s,dict) and isinstance(s.get('name'),str) and s['name']),
            album=album.get('title') or album.get('name') or raw.get('albumname') or None,
            durationSeconds=duration,cover=cover)
    except ValidationError:return None


def vkeys_candidate_from(raw: dict) -> SongCandidate | None:
    mid=raw.get('mid')
    title=raw.get('song')
    if not isinstance(mid,str) or not isinstance(title,str):
        return None
    singer_list=raw.get('singer_list') if isinstance(raw.get('singer_list'),list) else []
    artists=tuple(
        s['name'].strip()
        for s in singer_list
        if isinstance(s,dict) and isinstance(s.get('name'),str) and s['name'].strip()
    )
    if not artists and isinstance(raw.get('singer'),str):
        artists=tuple(part.strip() for part in raw['singer'].split('/') if part.strip())
    album=raw.get('album') if isinstance(raw.get('album'),str) and raw.get('album').strip() else None
    try:
        return SongCandidate(
            identity=TrackIdentity(providerId='qq',platformId=mid),
            title=title,
            artists=artists,
            album=album,
            durationSeconds=parse_vkeys_duration(raw.get('interval')),
            cover=parse_vkeys_cover(raw.get('cover')),
        )
    except ValidationError:
        return None


def parse_search_cursor(cursor: str | None, limit: int) -> tuple[str | None, int]:
    if cursor is None:
        return None, 1
    if not isinstance(cursor,str):
        raise CoreError(ErrorCode.INVALID_INPUT)
    if re.fullmatch(r'([2-9]|10):(1[0-5]|[1-9])',cursor):
        page,old_limit=map(int,cursor.split(':'))
        if old_limit!=limit:
            raise CoreError(ErrorCode.INVALID_INPUT)
        return 'classic', page
    match=re.fullmatch(r'vkeys:([2-9]|10):(1[0-5]|[1-9])',cursor)
    if match:
        page,old_limit=int(match.group(1)),int(match.group(2))
        if old_limit!=limit:
            raise CoreError(ErrorCode.INVALID_INPUT)
        return 'vkeys', page
    raise CoreError(ErrorCode.INVALID_INPUT)


class QQProvider:
    async def get_lyrics(self, identity):
        from app.lyrics import provider_lyrics
        return await provider_lyrics(self, identity)

    id='qq'

    def __init__(self,client: httpx.AsyncClient,*,cookie='',route_order=('official',),resolve_timeout=25,continue_on_transient=True,enabled_external_routes=(),allow_request_bound=False,search_routes=('classic','vkeys'),search_timeout=14,clock=monotonic,rerace_interval=SEARCH_RERACE_INTERVAL,rate_limit_cooldown=DEFAULT_RATE_LIMIT_COOLDOWN):
        if isinstance(route_order,(tuple,list)) and 'qqovo' in route_order:
            raise ValueError('qqovo 已移除，请从 MUSIC_CORE_QQ_RESOLVER_ORDER 删除该名称')
        if not isinstance(route_order,(list,tuple)) or not route_order or any(r not in ('official','vkeys','tang','xunhuisi') for r in route_order) or len(set(route_order))!=len(route_order):raise ValueError('QQ resolver order invalid')
        if type(resolve_timeout) not in (int,float) or not math.isfinite(resolve_timeout) or not 0<resolve_timeout<=60:raise ValueError('QQ resolve timeout invalid')
        if not isinstance(search_routes,(list,tuple)) or not search_routes or any(r not in ('classic','vkeys') for r in search_routes) or len(set(search_routes))!=len(search_routes):raise ValueError('QQ search routes invalid')
        if type(search_timeout) not in (int,float) or not math.isfinite(search_timeout) or not 0<search_timeout<=60:raise ValueError('QQ search timeout invalid')
        if type(continue_on_transient)is not bool:raise ValueError('QQ continuation policy invalid')
        if not isinstance(enabled_external_routes,(tuple,list)) or any(r not in ('vkeys','tang','xunhuisi') for r in enabled_external_routes):raise ValueError('External route selection invalid')
        if enabled_external_routes:self.available_routes=('official',*enabled_external_routes)
        if type(allow_request_bound)is not bool:raise ValueError('请求绑定媒体的启用选项必须为布尔值')
        self.allow_request_bound=allow_request_bound
        self.last_resolution=None
        self.last_search_route=None
        if allow_request_bound:self.available_routes=('official','vkeys','tang','xunhuisi')
        self.route_order=tuple(route_order)
        self.resolve_timeout=resolve_timeout
        self.search_routes=tuple(search_routes)
        self.search_timeout=search_timeout
        self.continue_on_transient=continue_on_transient
        self.client=client
        self._cookie=cookie
        self._clock=clock
        self._rerace_interval=float(rerace_interval)
        self._rate_limit_cooldown=float(rate_limit_cooldown)
        # 应用级内存搜索路线选择状态，不落盘，重启后重新建立。
        self._preferred_route: str | None = None
        self._last_race_at: float | None = None
        self._racing: bool = False
        self._generation: int = 0
        self._rate_limited_until: dict[str, float] = {}
        self._search_waiters: list[asyncio.Future] = []
        parsed=SimpleCookie()
        try:parsed.load(cookie)
        except Exception:raise CoreError(ErrorCode.INVALID_INPUT) from None
        self._uin=next((parsed[k].value for k in ('musicid','uin') if k in parsed and parsed[k].value.isdigit()),'0')
        self._key=next((parsed[k].value for k in ('musickey','qqmusic_key') if k in parsed),'')

    async def rpc(self,module: str,method: str,param: dict) -> dict:
        comm={'ct':24,'cv':0,'format':'json','uin':self._uin}
        if self._key:comm.update({'qq':self._uin,'authst':self._key,'tmeLoginType':'2'})
        payload={'comm':comm,'req_0':{'module':module,'method':method,'param':param}}
        headers={'User-Agent':'Mozilla/5.0','Referer':'https://y.qq.com/','Accept':'application/json'}
        if self._cookie:headers['Cookie']=self._cookie
        # 匿名web使用GET data；登录上下文只进POST正文，绝不进入URL。
        request=httpx.Request('POST',ENDPOINT,json=payload,headers=headers) if self._cookie else httpx.Request(
            'GET',ENDPOINT,params={'data':json.dumps(payload,separators=(',',':'),ensure_ascii=False)},headers=headers)
        data=await self.request_json(request)
        result=data.get('req_0')
        if not isinstance(result,dict):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        if result.get('code') in (401,403):raise CoreError(ErrorCode.ACCESS_DENIED)
        if result.get('code') in (1000,104009):
            error=CoreError(ErrorCode.PROVIDER_CONTEXT_REJECTED)
            error.platform_code=result['code']
            raise error
        if result.get('code')!=0:raise CoreError(ErrorCode.UPSTREAM_FAILURE)
        if not isinstance(result.get('data'),dict):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        return result['data']

    async def request_json(self,request: httpx.Request,*,timeout: float = 20,ok_codes=(0,None),isolate_auth: bool = False,platform_access: bool = True) -> dict:
        async def execute():
            response=None
            try:
                send_kwargs={'stream':True,'follow_redirects':False}
                if isolate_auth:
                    send_kwargs['auth']=None
                response=await self.client.send(request,**send_kwargs)
                retry_after=parse_retry_after(response.headers.get('retry-after'))
                if response.status_code in (401,403):
                    err=CoreError(ErrorCode.ACCESS_DENIED)
                    err.platform_restricted=platform_access
                    raise err
                if response.status_code==429:
                    err=CoreError(ErrorCode.UPSTREAM_RATE_LIMITED)
                    err.retry_after=retry_after
                    raise err
                if response.status_code!=200:raise CoreError(ErrorCode.UPSTREAM_FAILURE)
                body=bytearray()
                async for chunk in response.aiter_bytes():
                    body.extend(chunk)
                    if len(body)>2*1024*1024:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
                try:data=json.loads(body)
                except (ValueError,UnicodeError):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE) from None
                if not isinstance(data,dict):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
                if data.get('code') in (401,403,'401','403'):
                    err=CoreError(ErrorCode.ACCESS_DENIED)
                    err.platform_restricted=platform_access
                    raise err
                if data.get('code') in (429,'429'):
                    err=CoreError(ErrorCode.UPSTREAM_RATE_LIMITED)
                    err.retry_after=retry_after
                    raise err
                if data.get('code') is None and None not in ok_codes:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
                if data.get('code') not in ok_codes:raise CoreError(ErrorCode.UPSTREAM_FAILURE)
                return data
            finally:
                if response is not None:await response.aclose()
        try:return await asyncio.wait_for(execute(),timeout)
        except (httpx.TimeoutException,asyncio.TimeoutError):raise CoreError(ErrorCode.UPSTREAM_TIMEOUT) from None
        except httpx.HTTPError:raise CoreError(ErrorCode.UPSTREAM_FAILURE) from None

    async def _search_classic(self,query: str,limit: int,page: int,timeout: float | None = None) -> SearchPage:
        headers={'User-Agent':'Mozilla/5.0','Referer':'https://y.qq.com/'}
        if self._cookie:
            headers['Cookie']=self._cookie
        data=await self.request_json(
            httpx.Request('GET',SEARCH_URL,headers=headers,params={
                'w':query,'p':page,'n':limit,'format':'json','t':0,'platform':'yqq.json','new_json':1}),
            timeout=SEARCH_ROUTE_TIMEOUTS['classic'] if timeout is None else min(SEARCH_ROUTE_TIMEOUTS['classic'],timeout),
            platform_access=True,
        )
        body=data.get('data')
        song=body.get('song') if isinstance(body,dict) else None
        rows=song.get('list') if isinstance(song,dict) else None
        if not isinstance(rows,list) or any(not isinstance(row,dict) for row in rows):
            raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        items=[];seen=set()
        for row in rows[:limit]:
            candidate=candidate_from(row)
            if candidate and candidate.identity.key not in seen:
                items.append(candidate)
                seen.add(candidate.identity.key)
        total=song.get('totalnum')
        more=bool(rows) and page<10 and (not isinstance(total,int) or page*limit<total)
        return SearchPage(items=tuple(items),nextCursor=f'{page+1}:{limit}' if more else None)

    async def _search_vkeys(self,query: str,limit: int,page: int,timeout: float | None = None) -> SearchPage:
        # 第三方备用搜索绝不附带用户的 QQ Cookie 或共享客户端认证头。
        data=await self.request_json(
            httpx.Request('GET',VKEYS_SEARCH_URL,headers={'User-Agent':'Mozilla/5.0'},params={
                'word':query,'page':page,'num':limit}),
            timeout=SEARCH_ROUTE_TIMEOUTS['vkeys'] if timeout is None else min(SEARCH_ROUTE_TIMEOUTS['vkeys'],timeout),
            ok_codes=(200,),
            isolate_auth=True,
            platform_access=False,
        )
        try:
            check_access(data)
        except CoreError as error:
            if error.code==ErrorCode.ACCESS_DENIED:
                error.platform_restricted=True
            raise
        rows=data.get('data')
        if not isinstance(rows,list) or any(not isinstance(row,dict) for row in rows):
            raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        items=[];seen=set()
        for row in rows[:limit]:
            candidate=vkeys_candidate_from(row)
            if candidate and candidate.identity.key not in seen:
                items.append(candidate)
                seen.add(candidate.identity.key)
        more=len(rows)>=limit and page<10
        return SearchPage(items=tuple(items),nextCursor=f'vkeys:{page+1}:{limit}' if more else None)

    def _notify_search_waiters(self) -> None:
        waiters=self._search_waiters
        self._search_waiters=[]
        for waiter in waiters:
            if not waiter.done():
                waiter.set_result(None)

    def _is_route_rate_limited(self,route: str) -> bool:
        until=self._rate_limited_until.get(route)
        if until is None:
            return False
        if self._clock()<until:
            return True
        self._rate_limited_until.pop(route,None)
        return False

    def _record_rate_limit(self,route: str,error: CoreError) -> None:
        if error.code!=ErrorCode.UPSTREAM_RATE_LIMITED:
            return
        retry_after=getattr(error,'retry_after',None)
        cooldown=self._rate_limit_cooldown if retry_after is None else retry_after
        if cooldown>0:
            until=self._clock()+cooldown
            self._rate_limited_until[route]=max(self._rate_limited_until.get(route,0.0),until)

    async def _run_search_route(self,route: str,query: str,limit: int,page: int,remaining: float) -> SearchPage:
        if self._is_route_rate_limited(route):
            raise CoreError(ErrorCode.UPSTREAM_RATE_LIMITED)
        if remaining<=0:
            raise CoreError(ErrorCode.UPSTREAM_TIMEOUT)
        try:
            return await (
                self._search_classic(query,limit,page,timeout=remaining)
                if route=='classic'
                else self._search_vkeys(query,limit,page,timeout=remaining)
            )
        except CoreError as error:
            self._record_rate_limit(route,error)
            raise

    async def _race_search(self,query: str,limit: int,page: int,race_gen: int,loop_deadline: float) -> SearchPage:
        loop=asyncio.get_running_loop()
        tasks: dict[asyncio.Task, str]={}
        immediate_errors: dict[str, CoreError]={}
        committed=False
        try:
            remaining=loop_deadline-loop.time()
            if remaining<=0:
                raise CoreError(ErrorCode.UPSTREAM_TIMEOUT)
            for route in self.search_routes:
                if self._is_route_rate_limited(route):
                    immediate_errors[route]=CoreError(ErrorCode.UPSTREAM_RATE_LIMITED)
                else:
                    task=asyncio.create_task(self._run_search_route(route,query,limit,page,remaining))
                    tasks[task]=route
            if not tasks:
                combined=None
                for err in immediate_errors.values():
                    combined=err if combined is None else _pick_combined_error(combined,err)
                raise combined or CoreError(ErrorCode.UPSTREAM_RATE_LIMITED)

            pending=set(tasks.keys())
            errors=dict(immediate_errors)
            while pending:
                remaining=loop_deadline-loop.time()
                if remaining<=0:
                    raise CoreError(ErrorCode.UPSTREAM_TIMEOUT)
                done,pending=await asyncio.wait(pending,timeout=remaining,return_when=asyncio.FIRST_COMPLETED)
                if not done:
                    raise CoreError(ErrorCode.UPSTREAM_TIMEOUT)
                for task in done:
                    route=tasks[task]
                    try:
                        page_result=task.result()
                    except CoreError as error:
                        errors[route]=error
                        # 明确适用于 QQ 平台/账号/资源本身的限制必须立即遵守，不得借助另一条路线规避。
                        if error.code==ErrorCode.ACCESS_DENIED and getattr(error,'platform_restricted',False):
                            raise
                        continue
                    # 首个有效结果胜出：立即取消另一条未完成请求，被取消者不计为故障。
                    for loser in list(pending):
                        loser.cancel()
                    if pending:
                        await asyncio.gather(*pending,return_exceptions=True)
                        pending.clear()
                    if self._generation==race_gen:
                        self._preferred_route=route
                        self._last_race_at=self._clock()
                        self._racing=False
                        self._generation+=1
                        committed=True
                        self._notify_search_waiters()
                    self.last_search_route=route
                    return page_result

            # 双路线均失败：不记录虚假成功时间；若为技术故障清除旧优先路线以便下次重新竞速。
            combined=None
            for err in errors.values():
                combined=err if combined is None else _pick_combined_error(combined,err)
            if self._generation==race_gen:
                if all(err.code in SEARCH_RETRYABLE_CODES for err in errors.values()):
                    self._preferred_route=None
                self._racing=False
                self._generation+=1
                committed=True
                self._notify_search_waiters()
            raise combined or CoreError(ErrorCode.UPSTREAM_FAILURE)
        finally:
            unfinished=[task for task in tasks if not task.done()]
            for task in unfinished:
                task.cancel()
            if unfinished:
                await asyncio.gather(*unfinished,return_exceptions=True)
            if not committed and self._racing and self._generation==race_gen:
                self._racing=False
                self._generation+=1
                self._notify_search_waiters()

    async def _steady_search(self,route: str,start_gen: int,query: str,limit: int,page: int,loop_deadline: float) -> SearchPage:
        loop=asyncio.get_running_loop()
        try:
            page_result=await self._run_search_route(route,query,limit,page,loop_deadline-loop.time())
            self.last_search_route=route
            return page_result
        except CoreError as error:
            # 稳态单路线遇到权限拒绝或限流时直接返回，绝不主动请求备用路线规避限制。
            if error.code not in SEARCH_RETRYABLE_CODES:
                raise
            others=[r for r in self.search_routes if r!=route]
            if not others:
                raise
            fallback=others[0]
            remaining=loop_deadline-loop.time()
            if remaining<=0:
                raise CoreError(ErrorCode.UPSTREAM_TIMEOUT) from None
            try:
                page_result=await self._run_search_route(fallback,query,limit,page,remaining)
            except CoreError as fallback_error:
                if self._generation==start_gen and not self._racing and fallback_error.code in SEARCH_RETRYABLE_CODES:
                    self._preferred_route=None
                    self._generation+=1
                raise _pick_combined_error(error,fallback_error) from None
            if self._generation==start_gen:
                self._preferred_route=fallback
                self._generation+=1
            self.last_search_route=fallback
            return page_result

    async def search(self,query: str,limit: int,cursor: str | None = None) -> SearchPage:
        self.last_search_route=None
        if not isinstance(query,str) or not 1<=len(query.strip())<=80 or type(limit)is not int or not 1<=limit<=15:
            raise CoreError(ErrorCode.INVALID_INPUT)
        cleaned=query.strip()
        pinned_route,page=parse_search_cursor(cursor,limit)
        loop=asyncio.get_running_loop()
        loop_deadline=loop.time()+self.search_timeout

        if pinned_route is not None:
            if pinned_route not in self.search_routes:
                raise CoreError(ErrorCode.INVALID_INPUT)
            page_result=await self._run_search_route(pinned_route,cleaned,limit,page,loop_deadline-loop.time())
            self.last_search_route=pinned_route
            return page_result

        if len(self.search_routes)==1:
            only=self.search_routes[0]
            page_result=await self._run_search_route(only,cleaned,limit,page,loop_deadline-loop.time())
            self.last_search_route=only
            return page_result

        while True:
            remaining=loop_deadline-loop.time()
            if remaining<=0:
                raise CoreError(ErrorCode.UPSTREAM_TIMEOUT)
            now=self._clock()
            pref=self._preferred_route
            needs_rerace=pref is None or self._last_race_at is None or (now-self._last_race_at)>=self._rerace_interval

            if not needs_rerace and pref is not None:
                return await self._steady_search(pref,self._generation,cleaned,limit,page,loop_deadline)

            if not self._racing:
                self._racing=True
                self._generation+=1
                race_gen=self._generation
                return await self._race_search(cleaned,limit,page,race_gen,loop_deadline)

            # 周期性重新竞速期间，若已有优先路线，其他请求继续使用该路线。
            if pref is not None:
                return await self._steady_search(pref,self._generation,cleaned,limit,page,loop_deadline)

            # 冷启动竞速进行中：在自身剩余总预算内等待，不持锁，唤醒后检查结果或接棒。
            waiter=loop.create_future()
            self._search_waiters.append(waiter)
            try:
                await asyncio.wait_for(waiter,timeout=remaining)
            except asyncio.TimeoutError:
                raise CoreError(ErrorCode.UPSTREAM_TIMEOUT) from None
            finally:
                if waiter in self._search_waiters:
                    self._search_waiters.remove(waiter)

    # 默认只启用官方；外部资格需由调用方核实服务条件，顺序配置不能自行解禁。
    available_routes=('official',)

    async def resolve(self,identity: TrackIdentity,options: ResolveOptions | None = None) -> ResolvedMedia:
        self.last_resolution=None
        if identity.providerId!='qq':raise CoreError(ErrorCode.UNSUPPORTED_PROVIDER)
        options=options or ResolveOptions()
        quality=requested(options)
        async def execute():
            failure=None
            for route in self.route_order:
                if route not in self.available_routes:continue
                try:
                    result=await self._resolve_route(route,identity,options)
                    result=await qualify(self.client,result,quality)
                    if result.identity!=identity:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
                    if route=='official':self.last_resolution={'resolver':'official','identity':'official_mid_matched','protocol':'success','media':'upstream_unprobed','scope':'normal'}
                    return result
                except CoreError as error:
                    can_continue=(may_try_another_route(error.code)
                        or error.code in (ErrorCode.UPSTREAM_INVALID_RESPONSE,ErrorCode.UNTRUSTED_MEDIA)
                        or isinstance(error,UnsupportedRouteFormat))
                    if not self.continue_on_transient or not can_continue:raise
                    failure=error
            raise failure or CoreError(ErrorCode.CAPABILITY_UNSUPPORTED)
        try:return await asyncio.wait_for(execute(),self.resolve_timeout)
        except asyncio.TimeoutError:raise CoreError(ErrorCode.UPSTREAM_TIMEOUT) from None

    async def _resolve_route(self,route,identity,options):
        if route=='official':return await self._resolve_official(identity)
        from .qq_resolvers import vkeys,tang,xunhuisi
        adapter={'vkeys':vkeys,'tang':tang,'xunhuisi':xunhuisi}[route]
        result=await (adapter.resolve(self.client,identity.platformId,{'standard':4,'high':8,'lossless':10}[requested(options)]) if route=='vkeys' and requested(options) else adapter.resolve(self.client,identity.platformId))
        if result.response_mid is None and not self.allow_request_bound:raise CoreError(ErrorCode.MEDIA_UNAVAILABLE)
        if result.response_mid is not None and result.response_mid!=identity.platformId:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        from .qq_resolvers.media import verify_media
        representation=await (verify_media(self.client,result.url.get_secret_value(),detail=True) if options.purpose=='download' else verify_media(self.client,result.url.get_secret_value()))
        self.last_resolution={'resolver':route,'identity':result.evidence,'protocol':'success','media':'prefix_verified',
            'scope':'configured_preview' if self.allow_request_bound else 'normal'}
        return ResolvedMedia(id=uuid4().hex,identity=identity,resolvedAt=int(time()*1000),validUntil=None,
            upstreamUrl=result.url,headers={'User-Agent':'Mozilla/5.0'},representation=representation)

    async def _resolve_official(self,identity: TrackIdentity) -> ResolvedMedia:
        # 不构造猜测文件名，让平台按songmid选择当前允许访问的普通媒体表示。
        data=await self.rpc(VKEY_MODULE,'UrlGetVkey',{'songmid':[identity.platformId],'songtype':[0],
            'guid':str(randbelow(9_000_000_000)+1_000_000_000),'uin':self._uin,'loginflag':1 if self._key else 0,'platform':'20'})
        rows=data.get('midurlinfo')
        if not isinstance(rows,list) or len(rows)!=1 or not isinstance(rows[0],dict):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        row=rows[0]
        if row.get('result') in (401,403):raise CoreError(ErrorCode.ACCESS_DENIED)
        check_access(row)
        if row.get('songmid')!=identity.platformId:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        purl=row.get('purl') or row.get('wifiurl')
        if not purl:raise CoreError(ErrorCode.MEDIA_UNAVAILABLE)
        sip=data.get('sip')
        base=next((s for s in sip if isinstance(s,str) and s.startswith(('http://','https://'))),None) if isinstance(sip,list) else None
        if not isinstance(purl,str) or (not base and not purl.startswith(('http://','https://'))):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
        url=urljoin(base or '',purl)
        try:
            parsed=urlsplit(url)
            if parsed.scheme not in ('http','https') or not parsed.hostname or parsed.username or parsed.password:
                raise ValueError()
            if parsed.path.lower().endswith(QQ_ENCRYPTED_SUFFIXES):raise CoreError(ErrorCode.CAPABILITY_UNSUPPORTED)
            if parsed.path.lower().endswith(('.m3u8','.mpd')):raise UnsupportedRouteFormat()
            return ResolvedMedia(id=uuid4().hex,identity=identity,representation=MediaRepresentation(),
                resolvedAt=int(time()*1000),validUntil=None,upstreamUrl=url,
                headers={'User-Agent':'Mozilla/5.0','Referer':'https://y.qq.com/'})
        except (ValueError,ValidationError):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE) from None
