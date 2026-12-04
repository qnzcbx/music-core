"""QQ 平台 RPC 与已启用的备用路线编排。"""
import asyncio
import json
import math
import re
from http.cookies import SimpleCookie
from secrets import randbelow
from time import time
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

SEARCH_ROUTE_TIMEOUTS={'classic':8,'vkeys':7}
SEARCH_RETRYABLE_CODES=(
    ErrorCode.UPSTREAM_FAILURE,
    ErrorCode.UPSTREAM_TIMEOUT,
    ErrorCode.UPSTREAM_INVALID_RESPONSE,
    ErrorCode.PROVIDER_CONTEXT_REJECTED,
)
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

    def __init__(self,client: httpx.AsyncClient,*,cookie='',route_order=('official',),resolve_timeout=25,continue_on_transient=True,enabled_external_routes=(),allow_request_bound=False,search_routes=('classic','vkeys'),search_timeout=16):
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

    async def request_json(self,request: httpx.Request,*,timeout: float = 20,ok_codes=(0,None),isolate_auth: bool = False) -> dict:
        async def execute():
            response=None
            try:
                send_kwargs={'stream':True,'follow_redirects':False}
                if isolate_auth:
                    send_kwargs['auth']=None
                response=await self.client.send(request,**send_kwargs)
                if response.status_code in (401,403):raise CoreError(ErrorCode.ACCESS_DENIED)
                if response.status_code==429:raise CoreError(ErrorCode.UPSTREAM_RATE_LIMITED)
                if response.status_code!=200:raise CoreError(ErrorCode.UPSTREAM_FAILURE)
                body=bytearray()
                async for chunk in response.aiter_bytes():
                    body.extend(chunk)
                    if len(body)>2*1024*1024:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
                try:data=json.loads(body)
                except (ValueError,UnicodeError):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE) from None
                if not isinstance(data,dict):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
                if data.get('code') in (401,403,'401','403'):raise CoreError(ErrorCode.ACCESS_DENIED)
                if data.get('code') in (429,'429'):raise CoreError(ErrorCode.UPSTREAM_RATE_LIMITED)
                if data.get('code') is None and None not in ok_codes:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
                if data.get('code') not in ok_codes:raise CoreError(ErrorCode.UPSTREAM_FAILURE)
                return data
            finally:
                if response is not None:await response.aclose()
        try:return await asyncio.wait_for(execute(),timeout)
        except (httpx.TimeoutException,asyncio.TimeoutError):raise CoreError(ErrorCode.UPSTREAM_TIMEOUT) from None
        except httpx.HTTPError:raise CoreError(ErrorCode.UPSTREAM_FAILURE) from None

    async def _search_classic(self,query: str,limit: int,page: int) -> SearchPage:
        headers={'User-Agent':'Mozilla/5.0','Referer':'https://y.qq.com/'}
        if self._cookie:
            headers['Cookie']=self._cookie
        data=await self.request_json(
            httpx.Request('GET',SEARCH_URL,headers=headers,params={
                'w':query,'p':page,'n':limit,'format':'json','t':0,'platform':'yqq.json','new_json':1}),
            timeout=SEARCH_ROUTE_TIMEOUTS['classic'],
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

    async def _search_vkeys(self,query: str,limit: int,page: int) -> SearchPage:
        # 第三方备用搜索绝不附带用户的 QQ Cookie 或共享客户端认证头。
        data=await self.request_json(
            httpx.Request('GET',VKEYS_SEARCH_URL,headers={'User-Agent':'Mozilla/5.0'},params={
                'word':query,'page':page,'num':limit}),
            timeout=SEARCH_ROUTE_TIMEOUTS['vkeys'],
            ok_codes=(200,),
            isolate_auth=True,
        )
        check_access(data)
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

    async def search(self,query: str,limit: int,cursor: str | None = None) -> SearchPage:
        self.last_search_route=None
        if not isinstance(query,str) or not 1<=len(query.strip())<=80 or type(limit)is not int or not 1<=limit<=15:
            raise CoreError(ErrorCode.INVALID_INPUT)
        cleaned=query.strip()
        pinned_route,page=parse_search_cursor(cursor,limit)
        if pinned_route is not None:
            if pinned_route not in self.search_routes:
                raise CoreError(ErrorCode.INVALID_INPUT)
            routes=(pinned_route,)
        else:
            routes=self.search_routes

        async def execute() -> SearchPage:
            failure=None
            for route in routes:
                try:
                    page_result=await (
                        self._search_classic(cleaned,limit,page)
                        if route=='classic'
                        else self._search_vkeys(cleaned,limit,page)
                    )
                    self.last_search_route=route
                    return page_result
                except CoreError as error:
                    if pinned_route is not None or error.code not in SEARCH_RETRYABLE_CODES:
                        raise
                    failure=error
            raise failure or CoreError(ErrorCode.UPSTREAM_FAILURE)

        try:
            return await asyncio.wait_for(execute(),self.search_timeout)
        except asyncio.TimeoutError:
            raise CoreError(ErrorCode.UPSTREAM_TIMEOUT) from None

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
