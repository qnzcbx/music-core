"""QQ 搜索双路线竞速、优胜保持、故障切换、24h 重新竞速与冷启动接力离线回归测试。"""
import asyncio
import json
import httpx
import pytest
from fastapi.testclient import TestClient
from app.core.errors import CoreError, ErrorCode
from app.covers import cover_url
from app.main import create_app
from app.providers import qq as qq_module
from app.providers.qq import QQProvider, parse_retry_after, parse_vkeys_cover, parse_vkeys_duration, vkeys_candidate_from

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


def classic_ok(rows=None, total=3):
    rows = [CLASSIC_ROW] if rows is None else rows
    return httpx.Response(200, json={'code': 0, 'data': {'song': {'list': rows, 'totalnum': total}}})


def vkeys_ok(rows=None):
    rows = [VKEYS_ROW_1, VKEYS_ROW_2] if rows is None else rows
    return httpx.Response(200, json={'code': 200, 'message': '请求成功！', 'data': rows})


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
    assert parse_retry_after('30') == 30.0
    assert parse_retry_after('99999') == 3600.0
    assert parse_retry_after('') is None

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


def test_race_faster_route_wins_and_sticks_for_subsequent_searches():
    for fast_route in ('classic', 'vkeys'):
        calls = []

        async def handler(request):
            calls.append((request.url.host, dict(request.headers)))
            if request.url.host == 'api.vkeys.cn':
                assert 'cookie' not in request.headers
                assert 'authorization' not in request.headers
            is_fast = (request.url.host == 'c.y.qq.com') == (fast_route == 'classic')
            await asyncio.sleep(0.01 if is_fast else 0.15)
            return classic_ok() if request.url.host == 'c.y.qq.com' else vkeys_ok()

        async def scenario(p):
            p1 = await p.search('晴天', 2)
            assert p.last_search_route == fast_route
            calls_after_race = len(calls)
            assert calls_after_race == 2  # 首次竞速同时发两条路线
            p2 = await p.search('发如雪', 2)
            assert p.last_search_route == fast_route
            assert len(calls) == 3  # 后续搜索仅发优胜路线
            expected_host = 'c.y.qq.com' if fast_route == 'classic' else 'api.vkeys.cn'
            assert calls[-1][0] == expected_host
            return p1, p2

        (p1, p2), provider = run_qq(scenario, handler, cookie='uin=123456; qqmusic_key=private-user-cookie')
        assert len(p1.items) >= 1 and len(p2.items) >= 1
        assert provider._preferred_route == fast_route


def test_empty_result_is_valid_winner_and_never_triggers_fallback():
    calls = []

    async def handler(request):
        calls.append(request.url.host)
        if request.url.host == 'c.y.qq.com':
            return classic_ok(rows=[], total=0)
        await asyncio.sleep(0.1)
        return vkeys_ok()

    async def scenario(p):
        p1 = await p.search('极冷门无结果关键词', 2)
        assert p1.items == ()
        assert p1.nextCursor is None
        assert p.last_search_route == 'classic'
        calls.clear()
        p2 = await p.search('仍然无结果', 2)
        assert p2.items == ()
        assert calls == ['c.y.qq.com']
        return p2

    run_qq(scenario, handler)


@pytest.mark.parametrize('classic_fault', ['502', 'timeout', 'invalid_json', 'biz_error'])
def test_classic_technical_failure_lets_vkeys_win_without_leaking_cookie(classic_fault):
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
        return vkeys_ok()

    page, provider = run_qq(
        lambda p: p.search('晴天', 2),
        handler,
        cookie='uin=123456; qqmusic_key=private-user-cookie',
    )
    assert set(host for host, _ in calls) == {'c.y.qq.com', 'api.vkeys.cn'}
    assert provider.last_search_route == 'vkeys'
    assert [item.identity.platformId for item in page.items] == ['0039MnYb0qxYhV', '004Fs2FP1EvZYc']
    assert [item.title for item in page.items] == ['晴天', '晴天 (Live)']
    assert page.nextCursor == 'vkeys:2:2'


def test_steady_state_technical_failure_switches_preferred_route_and_both_failed_clears_state():
    mode = {'classic': 'ok', 'vkeys': 'slow'}
    calls = []

    async def handler(request):
        calls.append(request.url.host)
        if request.url.host == 'c.y.qq.com':
            if mode['classic'] == 'ok':
                return classic_ok()
            return httpx.Response(502)
        if mode['vkeys'] == 'slow':
            await asyncio.sleep(0.1)
            return vkeys_ok()
        if mode['vkeys'] == 'ok':
            return vkeys_ok()
        return httpx.Response(503)

    async def scenario(p):
        # 1. 首次竞速 classic 胜出
        await p.search('晴天', 2)
        assert p._preferred_route == 'classic'
        calls.clear()

        # 2. 稳态 classic 502 → 回退 vkeys 成功 → 切换优先路线为 vkeys
        mode['classic'] = 'fail'
        mode['vkeys'] = 'ok'
        await p.search('发如雪', 2)
        assert calls == ['c.y.qq.com', 'api.vkeys.cn']
        assert p._preferred_route == 'vkeys'
        calls.clear()

        # 3. 稳态仅调用 vkeys
        await p.search('稻香', 2)
        assert calls == ['api.vkeys.cn']
        calls.clear()

        # 4. 两条路线均技术失败 → 清除 preferred_route，下次首页搜索重新竞速
        mode['vkeys'] = 'fail'
        with pytest.raises(CoreError) as exc:
            await p.search('七里香', 2)
        assert exc.value.code == ErrorCode.UPSTREAM_FAILURE
        assert calls == ['api.vkeys.cn', 'c.y.qq.com']
        assert p._preferred_route is None
        calls.clear()

        mode['classic'] = 'ok'
        mode['vkeys'] = 'ok'
        await p.search('青花瓷', 2)
        assert set(calls) == {'c.y.qq.com', 'api.vkeys.cn'}
        assert p._preferred_route in ('classic', 'vkeys')

    run_qq(scenario, handler)


def test_24h_rerace_cycle_with_injectable_monotonic_clock_and_restart_resets():
    now = [1000.0]
    mode = {'classic_delay': 0.0, 'vkeys_delay': 0.1}
    calls = []

    async def handler(request):
        calls.append(request.url.host)
        if request.url.host == 'c.y.qq.com':
            if mode['classic_delay']:
                await asyncio.sleep(mode['classic_delay'])
            return classic_ok()
        if mode['vkeys_delay']:
            await asyncio.sleep(mode['vkeys_delay'])
        return vkeys_ok()

    async def scenario(p):
        # 首次竞速 classic 胜出
        await p.search('晴天', 2)
        assert p._preferred_route == 'classic'
        calls.clear()

        # 不足 24h（23h59m）不重新竞速
        now[0] += 24 * 3600 - 60
        await p.search('发如雪', 2)
        assert calls == ['c.y.qq.com']
        calls.clear()

        # 超过 24h 后首次首页搜索重新竞速，vkeys 更快则切换
        now[0] += 120
        mode['classic_delay'] = 0.12
        mode['vkeys_delay'] = 0.0
        await p.search('稻香', 2)
        assert set(calls) == {'c.y.qq.com', 'api.vkeys.cn'}
        assert p._preferred_route == 'vkeys'

    run_qq(scenario, handler, clock=lambda: now[0])

    # 应用重启（新 Provider 实例）重新建立路线选择状态
    calls.clear()
    mode['classic_delay'] = 0.0
    mode['vkeys_delay'] = 0.1
    _, restarted = run_qq(lambda p: p.search('晴天', 2), handler, clock=lambda: now[0])
    assert set(calls) == {'c.y.qq.com', 'api.vkeys.cn'}
    assert restarted._preferred_route == 'classic'


@pytest.mark.parametrize('status,body,expected', [
    (401, None, ErrorCode.ACCESS_DENIED),
    (403, None, ErrorCode.ACCESS_DENIED),
    (429, None, ErrorCode.UPSTREAM_RATE_LIMITED),
    (200, {'code': 403}, ErrorCode.ACCESS_DENIED),
    (200, {'code': 429}, ErrorCode.UPSTREAM_RATE_LIMITED),
])
def test_steady_state_access_denied_and_rate_limit_stop_without_fallback(status, body, expected):
    step = {'phase': 'init'}
    calls = []

    async def handler(request):
        calls.append(request.url.host)
        if step['phase'] == 'init':
            if request.url.host == 'c.y.qq.com':
                return classic_ok()
            await asyncio.sleep(0.1)
            return vkeys_ok()
        return httpx.Response(status, json=body) if body is not None else httpx.Response(status)

    async def scenario(p):
        await p.search('晴天', 2)
        assert p._preferred_route == 'classic'
        step['phase'] = 'deny'
        calls.clear()
        with pytest.raises(CoreError) as exc:
            await p.search('发如雪', 2)
        assert exc.value.code == expected
        # 稳态权限拒绝或限流绝不请求备用路线
        assert calls == ['c.y.qq.com']

    run_qq(scenario, handler)


def test_platform_restriction_during_race_not_bypassed_by_other_route():
    async def handler(request):
        if request.url.host == 'c.y.qq.com':
            return httpx.Response(403)
        await asyncio.sleep(0.08)
        return vkeys_ok()

    with pytest.raises(CoreError) as exc:
        run_qq(lambda p: p.search('晴天', 2), handler)
    assert exc.value.code == ErrorCode.ACCESS_DENIED

    # vkeys 返回明确 QQ 平台限制字段（如 regionBlocked）同样不可被绕过
    async def vkeys_platform_restricted(request):
        if request.url.host == 'api.vkeys.cn':
            return httpx.Response(200, json={'code': 200, 'regionBlocked': True, 'data': []})
        await asyncio.sleep(0.08)
        return classic_ok()

    with pytest.raises(CoreError) as exc2:
        run_qq(lambda p: p.search('晴天', 2), vkeys_platform_restricted)
    assert exc2.value.code == ErrorCode.ACCESS_DENIED


def test_service_rate_limit_coexists_with_valid_other_route_and_honors_retry_after():
    now = [100.0]
    calls = []

    async def handler(request):
        calls.append(request.url.host)
        if request.url.host == 'c.y.qq.com':
            return httpx.Response(429, headers={'Retry-After': '30'})
        await asyncio.sleep(0.02)
        return vkeys_ok()

    async def scenario(p):
        # 竞速中 classic 429，不取消已发出的合法 vkeys 请求
        page = await p.search('晴天', 2)
        assert p.last_search_route == 'vkeys'
        assert len(page.items) == 2
        assert p._is_route_rate_limited('classic') is True

        # Retry-After 30 秒内，Pinned Classic 直接按限流返回，不发网络请求
        calls.clear()
        with pytest.raises(CoreError) as exc:
            await p.search('晴天', 2, '2:2')
        assert exc.value.code == ErrorCode.UPSTREAM_RATE_LIMITED
        assert calls == []

        # 超过 30 秒后解除限流
        now[0] += 31.0
        assert p._is_route_rate_limited('classic') is False

    run_qq(scenario, handler, clock=lambda: now[0])


def test_both_routes_fail_in_race_preserves_access_or_rate_limit_error():
    async def handler(request):
        if request.url.host == 'c.y.qq.com':
            return httpx.Response(502)
        return httpx.Response(429)

    with pytest.raises(CoreError) as exc:
        run_qq(lambda p: p.search('晴天', 2), handler)
    assert exc.value.code == ErrorCode.UPSTREAM_RATE_LIMITED


def test_cold_start_concurrent_waiters_and_baton_relay_on_racer_cancel():
    race_starts = []
    classic_gate = asyncio.Event()
    vkeys_gate = asyncio.Event()
    vkeys_calls = []

    async def handler(request):
        word = request.url.params.get('w') or request.url.params.get('word')
        if request.url.host == 'c.y.qq.com':
            race_starts.append(('classic', word))
            await classic_gate.wait()
            return classic_ok()
        vkeys_calls.append(word)
        if word == 'first':
            await vkeys_gate.wait()
        await asyncio.sleep(0.01)
        return vkeys_ok()

    async def scenario():
        async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
            p = QQProvider(client, search_timeout=2.0)
            t1 = asyncio.create_task(p.search('first', 2))
            await asyncio.sleep(0.02)
            assert p._racing is True
            # 三个并发等待者不重复发起竞速
            t2 = asyncio.create_task(p.search('second', 2))
            t3 = asyncio.create_task(p.search('third', 2))
            t4 = asyncio.create_task(p.search('fourth', 2))
            await asyncio.sleep(0.02)
            assert race_starts == [('classic', 'first')]
            assert vkeys_calls == ['first']

            # 取消其中一个等待者，不影响其余请求
            t4.cancel()
            with pytest.raises(asyncio.CancelledError):
                await t4

            # 取消首个竞速者 → 释放竞速资格并唤醒等待者，仅一个接棒成为新竞速者
            t1.cancel()
            with pytest.raises(asyncio.CancelledError):
                await t1

            res2, res3 = await asyncio.gather(t2, t3)
            assert len(res2.items) == 2 and len(res3.items) == 2
            assert p._preferred_route == 'vkeys'
            assert p._racing is False
            # 只有 1 个等待者接棒发起了 classic 竞速，另一个等待者复用胜出路线 vkeys
            assert len(race_starts) == 2

    asyncio.run(scenario())


def test_takeover_does_not_reset_total_timeout_budget():
    blocker = asyncio.Event()

    async def handler(request):
        await blocker.wait()
        return classic_ok()

    async def scenario():
        async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
            p = QQProvider(client, search_timeout=0.18)
            t1 = asyncio.create_task(p.search('first', 2))
            await asyncio.sleep(0.03)
            t2 = asyncio.create_task(p.search('second', 2))
            await asyncio.sleep(0.08)
            # t1 被取消，t2 接棒时总剩余预算仅约 0.07s，不应重置为 0.18s
            t1.cancel()
            with pytest.raises(asyncio.CancelledError):
                await t1
            loop = asyncio.get_running_loop()
            t_mark = loop.time()
            with pytest.raises(CoreError) as exc:
                await t2
            elapsed_after_takeover = loop.time() - t_mark
            assert exc.value.code == ErrorCode.UPSTREAM_TIMEOUT
            assert elapsed_after_takeover < 0.14
            assert p._racing is False

    asyncio.run(scenario())


def test_stale_slow_request_does_not_overwrite_newer_generation():
    slow_fallback_gate = asyncio.Event()
    mode = {'classic': 'ok', 'vkeys': 'slow'}

    async def handler(request):
        word = request.url.params.get('w') or request.url.params.get('word')
        if request.url.host == 'c.y.qq.com':
            if mode['classic'] == 'ok':
                return classic_ok()
            return httpx.Response(502)
        if word == 'stale':
            await slow_fallback_gate.wait()
            return vkeys_ok()
        if mode['vkeys'] == 'slow':
            await asyncio.sleep(0.08)
        return vkeys_ok()

    async def scenario():
        async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
            p = QQProvider(client, search_timeout=2.0)
            await p.search('init', 2)
            assert p._preferred_route == 'classic'

            # 发起一个将在 classic 失败并卡在 vkeys 回退的旧请求
            mode['classic'] = 'fail'
            stale_task = asyncio.create_task(p.search('stale', 2))
            await asyncio.sleep(0.03)

            # 期间发生了更新代次的路线状态变更（例如重新竞速选出 classic）
            p._preferred_route = 'classic'
            p._generation += 10
            latest_gen = p._generation

            slow_fallback_gate.set()
            page = await stale_task
            assert len(page.items) == 2
            # 旧请求晚到不得覆盖最新代次的优先路线
            assert p._preferred_route == 'classic'
            assert p._generation == latest_gen

    asyncio.run(scenario())


def test_vkeys_mid_flows_directly_into_existing_playback_resolve():
    def handler(request):
        if request.url.host == 'c.y.qq.com':
            return httpx.Response(503)
        if request.url.host == 'api.vkeys.cn':
            return vkeys_ok([VKEYS_ROW_1])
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


def test_cursor_pins_pagination_route_even_when_preferred_route_changes():
    # Classic 第 2 页故障时不得静默切到 vkeys，即使全局优先路线已切换为 vkeys
    classic_calls = []

    def classic_p2_fails(request):
        classic_calls.append(request.url.host)
        return httpx.Response(502)

    async def pin_scenario(p):
        p._preferred_route = 'vkeys'
        p._last_race_at = p._clock()
        with pytest.raises(CoreError) as exc:
            await p.search('晴天', 2, '2:2')
        assert exc.value.code == ErrorCode.UPSTREAM_FAILURE
        assert classic_calls == ['c.y.qq.com']

    run_qq(pin_scenario, classic_p2_fails)

    # vkeys 第 2 页仅请求 vkeys，且不足 limit 时结束分页
    vkeys_calls = []

    def vkeys_p2_ok(request):
        vkeys_calls.append((request.url.host, request.url.params.get('page')))
        assert request.url.host == 'api.vkeys.cn'
        return vkeys_ok([VKEYS_ROW_2])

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
            return classic_ok()
        await asyncio.sleep(0.02)
        return vkeys_ok([VKEYS_ROW_1])

    page, provider = run_qq(lambda p: p.search('晴天', 2), handler, search_timeout=1.5)
    assert set(calls) == {'c.y.qq.com', 'api.vkeys.cn'}
    assert provider.last_search_route == 'vkeys'
    assert len(page.items) == 1


def test_api_search_maps_rate_limited_to_429():
    app = create_app(transport=httpx.MockTransport(lambda r: httpx.Response(429)))
    with TestClient(app) as client:
        response = client.post('/api/search', json={'providerId': 'qq', 'query': '晴天', 'limit': 15})
        assert response.status_code == 429
        assert response.json()['error']['code'] == 'upstream_rate_limited'
        assert response.json()['error']['retryable'] is True
