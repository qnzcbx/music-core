"""QQ 搜索备用路线（classic → vkeys）离线回归测试，全部使用 MockTransport。"""
import asyncio
import json
import httpx
import pytest
from fastapi.testclient import TestClient
from app.core.errors import CoreError, ErrorCode
from app.covers import cover_url
from app.main import create_app
from app.providers import qq as qq_module
from app.providers.qq import QQProvider, parse_vkeys_cover, parse_vkeys_duration, vkeys_candidate_from

CLASSIC_ROW = {
    'mid': '0039MnYb0qxYhV',
    'title': '晴天',
    'singer': [{'name': '周杰伦'}],
    'album': {'mid': '000MkMni19ClKG', 'title': '叶惠美'},
    'interval': 269,
}

VKEYS_ROW_1 = {
    'id': 97773,
    'mid': '0039MnYb0qxYhV',
    'song': '晴天',
    'album': '叶惠美',
    'singer': '周杰伦',
    'singer_list': [{'id': 4558, 'name': '周杰伦'}],
    'cover': 'https://y.qq.com/music/photo_new/T002R800x800M000000MkMni19ClKG.jpg',
    'interval': '4分29秒',
}

VKEYS_ROW_2 = {
    'id': 200001,
    'mid': '004Fs2FP1EvZYc',
    'song': '晴天 (Live)',
    'album': '演唱会精选',
    'singer': '周杰伦/嘉宾',
    'singer_list': [],
    'cover': 'https://y.qq.com/music/photo_new/T002R800x800M000003xWWHI0aq8ZI.jpg',
    'interval': '4分9秒',
}


def run_qq(call, handler, **kwargs):
    async def execute():
        async with httpx.AsyncClient(
            transport=httpx.MockTransport(handler),
            cookies={'qqmusic_key': 'secret-client-cookie'},
            headers={'Authorization': 'Bearer secret-token'},
            auth=('secret-user', 'secret-pass'),
        ) as client:
            provider = QQProvider(client, **kwargs)
            return await call(provider), provider

    return asyncio.run(execute())


def test_vkeys_candidate_duration_and_cover_normalization():
    assert parse_vkeys_duration('4分29秒') == 269
    assert parse_vkeys_duration('1小时2分3秒') == 3723
    assert parse_vkeys_duration('45秒') == 45
    assert parse_vkeys_duration('invalid') is None
    assert parse_vkeys_duration(True) is None

    normalized = parse_vkeys_cover(VKEYS_ROW_1['cover'])
    assert normalized == 'https://y.gtimg.cn/music/photo_new/T002R500x500M000000MkMni19ClKG.jpg'
    assert cover_url(normalized) == normalized
    assert parse_vkeys_cover('https://evil.example/music/photo_new/T002R800x800M000000MkMni19ClKG.jpg') is None

    song1 = vkeys_candidate_from(VKEYS_ROW_1)
    assert song1 is not None
    assert song1.identity.providerId == 'qq'
    assert song1.identity.platformId == '0039MnYb0qxYhV'
    assert song1.artists == ('周杰伦',)
    assert song1.durationSeconds == 269
    assert str(song1.cover) == normalized

    song2 = vkeys_candidate_from(VKEYS_ROW_2)
    assert song2 is not None
    assert song2.title == '晴天 (Live)'
    assert song2.artists == ('周杰伦', '嘉宾')
    assert song2.durationSeconds == 249


def test_classic_success_and_empty_never_call_vkeys():
    for rows, total in [([CLASSIC_ROW], 3), ([], 0)]:
        calls = []

        def handler(request):
            calls.append(request.url.host)
            assert request.url.host == 'c.y.qq.com'
            return httpx.Response(200, json={'code': 0, 'data': {'song': {'list': rows, 'totalnum': total}}})

        page, provider = run_qq(lambda p: p.search('晴天', 2), handler)
        assert calls == ['c.y.qq.com']
        assert provider.last_search_route == 'classic'
        assert len(page.items) == len(rows)
        assert page.nextCursor == ('2:2' if rows else None)


@pytest.mark.parametrize('status,body,expected', [
    (401, None, ErrorCode.ACCESS_DENIED),
    (403, None, ErrorCode.ACCESS_DENIED),
    (429, None, ErrorCode.UPSTREAM_RATE_LIMITED),
    (200, {'code': 403}, ErrorCode.ACCESS_DENIED),
    (200, {'code': 429}, ErrorCode.UPSTREAM_RATE_LIMITED),
])
def test_classic_access_denied_and_rate_limit_stop_without_fallback(status, body, expected):
    calls = []

    def handler(request):
        calls.append(request.url.host)
        return httpx.Response(status, json=body) if body is not None else httpx.Response(status)

    with pytest.raises(CoreError) as exc:
        run_qq(lambda p: p.search('晴天', 2), handler)
    assert exc.value.code == expected
    assert calls == ['c.y.qq.com']


@pytest.mark.parametrize('classic_fault', ['502', 'timeout', 'invalid_json', 'biz_error'])
def test_classic_technical_failure_falls_back_to_vkeys_without_leaking_cookie(classic_fault):
    calls = []

    def handler(request):
        calls.append((request.url.host, dict(request.headers)))
        if request.url.host == 'c.y.qq.com':
            if classic_fault == '502':
                return httpx.Response(502)
            if classic_fault == 'timeout':
                raise httpx.ReadTimeout('classic stalled')
            if classic_fault == 'invalid_json':
                return httpx.Response(200, content=b'<html>busy</html>')
            return httpx.Response(200, json={'code': -1})
        assert request.url.host == 'api.vkeys.cn'
        assert request.url.path == '/v2/music/tencent/search/song'
        assert request.url.params['word'] == '晴天'
        assert request.url.params['page'] == '1'
        assert request.url.params['num'] == '2'
        assert 'cookie' not in request.headers
        assert 'authorization' not in request.headers
        return httpx.Response(200, json={'code': 200, 'message': '请求成功！', 'data': [VKEYS_ROW_1, VKEYS_ROW_2]})

    page, provider = run_qq(
        lambda p: p.search('晴天', 2),
        handler,
        cookie='uin=123456; qqmusic_key=private-user-cookie',
    )
    assert [host for host, _ in calls] == ['c.y.qq.com', 'api.vkeys.cn']
    assert provider.last_search_route == 'vkeys'
    assert [item.identity.platformId for item in page.items] == ['0039MnYb0qxYhV', '004Fs2FP1EvZYc']
    assert [item.title for item in page.items] == ['晴天', '晴天 (Live)']
    assert page.nextCursor == 'vkeys:2:2'


def test_vkeys_mid_flows_directly_into_existing_playback_resolve():
    def handler(request):
        if request.url.host == 'c.y.qq.com':
            return httpx.Response(503)
        if request.url.host == 'api.vkeys.cn':
            return httpx.Response(200, json={'code': 200, 'data': [VKEYS_ROW_1]})
        assert request.url.host == 'u.y.qq.com'
        payload = json.loads(request.url.params['data'])
        assert payload['req_0']['param']['songmid'] == ['0039MnYb0qxYhV']
        return httpx.Response(200, json={
            'code': 0,
            'req_0': {
                'code': 0,
                'data': {
                    'sip': ['https://isure.stream.qqmusic.qq.com/'],
                    'midurlinfo': [{'songmid': '0039MnYb0qxYhV', 'result': 0, 'purl': 'C400test.m4a'}],
                },
            },
        })

    async def execute():
        async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
            provider = QQProvider(client)
            page = await provider.search('晴天', 2)
            assert page.nextCursor is None
            media = await provider.resolve(page.items[0].identity)
            assert media.identity == page.items[0].identity

    asyncio.run(execute())


def test_cursor_pins_pagination_route_and_never_mixes_routes_on_failure():
    # Classic 第 2 页故障时不得静默切到 vkeys
    classic_calls = []

    def classic_p2_fails(request):
        classic_calls.append(request.url.host)
        return httpx.Response(502)

    with pytest.raises(CoreError) as exc:
        run_qq(lambda p: p.search('晴天', 2, '2:2'), classic_p2_fails)
    assert exc.value.code == ErrorCode.UPSTREAM_FAILURE
    assert classic_calls == ['c.y.qq.com']

    # vkeys 第 2 页仅请求 vkeys，且不足 limit 时结束分页
    vkeys_calls = []

    def vkeys_p2_ok(request):
        vkeys_calls.append((request.url.host, request.url.params.get('page')))
        assert request.url.host == 'api.vkeys.cn'
        return httpx.Response(200, json={'code': 200, 'data': [VKEYS_ROW_2]})

    page, provider = run_qq(lambda p: p.search('晴天', 2, 'vkeys:2:2'), vkeys_p2_ok)
    assert vkeys_calls == [('api.vkeys.cn', '2')]
    assert provider.last_search_route == 'vkeys'
    assert [item.identity.platformId for item in page.items] == ['004Fs2FP1EvZYc']
    assert page.nextCursor is None

    # vkeys 第 2 页故障时不得静默切回 Classic
    vkeys_fail_calls = []

    def vkeys_p2_fails(request):
        vkeys_fail_calls.append(request.url.host)
        return httpx.Response(503)

    with pytest.raises(CoreError) as exc2:
        run_qq(lambda p: p.search('晴天', 2, 'vkeys:2:2'), vkeys_p2_fails)
    assert exc2.value.code == ErrorCode.UPSTREAM_FAILURE
    assert vkeys_fail_calls == ['api.vkeys.cn']


@pytest.mark.parametrize('cursor', ['vkeys:1:2', 'vkeys:2:3', 'vkeys:11:2', 'mobile:2:2'])
def test_invalid_vkeys_cursor_rejected(cursor):
    with pytest.raises(CoreError) as exc:
        run_qq(lambda p: p.search('晴天', 2, cursor), lambda r: pytest.fail('无效游标不应发请求'))
    assert exc.value.code == ErrorCode.INVALID_INPUT


def test_classic_timeout_leaves_budget_for_vkeys(monkeypatch):
    monkeypatch.setitem(qq_module.SEARCH_ROUTE_TIMEOUTS, 'classic', 0.05)
    monkeypatch.setitem(qq_module.SEARCH_ROUTE_TIMEOUTS, 'vkeys', 1.0)
    calls = []

    async def handler(request):
        calls.append(request.url.host)
        if request.url.host == 'c.y.qq.com':
            await asyncio.sleep(0.5)
            return httpx.Response(200, json={'code': 0, 'data': {'song': {'list': [CLASSIC_ROW], 'totalnum': 1}}})
        return httpx.Response(200, json={'code': 200, 'data': [VKEYS_ROW_1]})

    page, provider = run_qq(lambda p: p.search('晴天', 2), handler, search_timeout=1.5)
    assert calls == ['c.y.qq.com', 'api.vkeys.cn']
    assert provider.last_search_route == 'vkeys'
    assert len(page.items) == 1


def test_api_search_maps_rate_limited_to_429():
    app = create_app(transport=httpx.MockTransport(lambda r: httpx.Response(429)))
    with TestClient(app) as client:
        response = client.post('/api/search', json={'providerId': 'qq', 'query': '晴天', 'limit': 15})
        assert response.status_code == 429
        assert response.json()['error']['code'] == 'upstream_rate_limited'
        assert response.json()['error']['retryable'] is True
