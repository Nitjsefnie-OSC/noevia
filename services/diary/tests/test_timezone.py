"""Pin fallback clocks to TZ, independently of the developer/CI host zone."""
import json
import os
from pathlib import Path
import subprocess
import sys

import pytest


@pytest.mark.parametrize('zone,instant,day,header', [
    ('America/New_York', '2026-09-10T01:20:00+00:00', '2026-09-09', '### 21:20'),
    ('America/New_York', '2026-01-10T01:20:00+00:00', '2026-01-09', '### 20:20'),
    ('Asia/Tokyo', '2026-09-10T01:20:00+00:00', '2026-09-10', '### 10:20'),
    ('UTC', '2026-09-10T01:20:00+00:00', '2026-09-10', '### 01:20'),
])
def test_fallbacks_use_process_timezone(zone, instant, day, header):
    # A fresh interpreter receives TZ exactly as the container does. Freeze only
    # the instant: fromtimestamp still delegates zone conversion to the OS.
    # No prompts, real corpus, or write path are involved.
    script = '''
import json
import sys
from datetime import datetime
from types import SimpleNamespace
from unittest.mock import Mock, patch
import agent.app as appmod
from agent import corpus

instant = datetime.fromisoformat(sys.argv[1]).timestamp()
class FrozenDatetime(datetime):
    @classmethod
    def now(cls, tz=None):
        return cls.fromtimestamp(instant, tz)

store = Mock()
store.get_day_text.return_value = ''
store.get_standing_sections_text.return_value = ''
with patch.object(appmod, 'datetime', FrozenDatetime), \
     patch.object(corpus, 'datetime', FrozenDatetime), \
     patch.object(appmod, 'check_auth', return_value=True), \
     patch.object(appmod, '_tenant_state', return_value=SimpleNamespace(store=store)):
    response = json.loads(appmod.api_day(None).body)
    store.get_day_text.assert_called_once_with(
        FrozenDatetime.now().date(), max_chars=12000, include_markers=True)
    print(json.dumps([response['day'], corpus.render_subsection_header()]))
'''
    result = subprocess.run(
        [sys.executable, '-c', script, instant],
        cwd=Path(__file__).resolve().parents[1],
        env={**os.environ, 'TZ': zone},
        capture_output=True, text=True, check=True,
    )
    assert json.loads(result.stdout) == [day, header]


def test_api_day_uses_requested_tz_with_server_fallback():
    """#3601: at 2026-12-08T04:39:00Z on an America/New_York host (23:39 Dec 7 locally),
    ?tz=UTC must report 2026-12-08 while omitted/unknown tz falls back to 2026-12-07."""
    script = '''
import json
import sys
from datetime import datetime
from types import SimpleNamespace
from unittest.mock import Mock, patch
import agent.app as appmod

instant = datetime.fromisoformat(sys.argv[1]).timestamp()
class FrozenDatetime(datetime):
    @classmethod
    def now(cls, tz=None):
        return cls.fromtimestamp(instant, tz)

store = Mock()
store.get_day_text.return_value = ""
store.get_standing_sections_text.return_value = ""
with patch.object(appmod, "datetime", FrozenDatetime), \
     patch.object(appmod, "check_auth", return_value=True), \
     patch.object(appmod, "_tenant_state", return_value=SimpleNamespace(store=store)):
    r_utc = json.loads(appmod.api_day(None, tz="UTC").body)
    r_tokyo = json.loads(appmod.api_day(None, tz="Asia/Tokyo").body)
    r_offset = json.loads(appmod.api_day(None, tz="+05:30").body)
    r_ny = json.loads(appmod.api_day(None, tz="America/New_York").body)
    r_default = json.loads(appmod.api_day(None).body)
    r_invalid = json.loads(appmod.api_day(None, tz="Not/A_Zone").body)
    print(json.dumps([r_utc["day"], r_tokyo["day"], r_offset["day"], r_ny["day"], r_default["day"], r_invalid["day"]]))
'''
    result = subprocess.run(
        [sys.executable, "-c", script, "2026-12-08T04:39:00+00:00"],
        cwd=Path(__file__).resolve().parents[1],
        env={**os.environ, "TZ": "America/New_York"},
        capture_output=True, text=True, check=True,
    )
    assert json.loads(result.stdout) == [
        "2026-12-08",
        "2026-12-08",
        "2026-12-08",
        "2026-12-07",
        "2026-12-07",
        "2026-12-07",
    ]
