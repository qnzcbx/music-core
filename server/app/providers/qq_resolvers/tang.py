"""Tang 只读取正选媒体字段，使用 MID 和已有元数据核对身份。"""
import re
import httpx
from app.core.errors import CoreError,ErrorCode
from . import check_mid,request_json,result


def _normalize_title(value: str) -> str:
    return ''.join(value.split()).replace('（','(').replace('）',')').casefold()


def _title_matches(actual: str, expected: str) -> bool:
    actual_norm=_normalize_title(actual)
    expected_norm=_normalize_title(expected)
    if not actual_norm or not expected_norm:
        return False
    if actual_norm==expected_norm:
        return True
    # Tang 在 song_mid 已精确匹配时常返回不含括号版本后缀的 QQ 基础歌名。
    candidate=expected_norm
    while candidate.endswith(')') and '(' in candidate:
        prefix=candidate[:candidate.rfind('(')]
        if not prefix:
            break
        if actual_norm==prefix:
            return True
        candidate=prefix
    return False


async def resolve(client,mid,*,expected_title=None,expected_artist=None):
    check_mid(mid)
    data=await request_json(client,httpx.Request('GET','https://tang.api.s01s.cn/music_open_api.php',
        params={'mid':mid},headers={'User-Agent':'Mozilla/5.0'}))
    if data.get('song_mid')!=mid:raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
    if not isinstance(data.get('song_name'),str) or not isinstance(data.get('singer_name'),str):raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
    if not data['song_name'].strip() or not data['singer_name'].strip():raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
    if expected_title is not None and not _title_matches(data['song_name'],expected_title):
        raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
    if expected_artist is not None:
        expected_set={p.strip().casefold() for p in re.split(r'[/,、，&;]',expected_artist) if p.strip()}
        actual_set={p.strip().casefold() for p in re.split(r'[/,、，&;]',data['singer_name']) if p.strip()}
        if not actual_set or not actual_set<=expected_set:
            raise CoreError(ErrorCode.UPSTREAM_INVALID_RESPONSE)
    url=next((data[k] for k in ('song_play_url_sq','song_play_url_pq','song_play_url_hq','song_play_url','song_play_url_standard','song_play_url_fq') if data.get(k)),None)
    return result('tang',mid,{**data,'url':url})
