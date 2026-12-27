#!/usr/bin/env bash
# Own-repo guard: do not depend on an unmerged companion core checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
python3 - "$here/build/web.Dockerfile" "$here/.github/workflows/ci.yml" <<'PYGUARD'
import sys
from pathlib import Path
import re
s=Path(sys.argv[1]).read_text()
front='COPY --from=front /out/ /tmp/qualified-front/'
client='{name:"client",files:listDir("tests/client"),concurrency:clientConcurrency,timeout:120000}'
server='{name:"server",files:listDir("tests/server"),concurrency:1,timeout:120000}'
phase='{name:"qualification",files:[path.resolve("tests/server/code-actions-performance.qualification.cjs")],concurrency:1,timeout:null}'
assert s.count('tests/server/code-actions-performance.qualification.cjs')==1,'mandatory isolated performance qualification missing/duplicated'
assert s.count(phase)==1,'mandatory isolated performance qualification group missing/duplicated'
assert s.index(front)<s.index(client)<s.index(server)<s.index(phase)<s.index('npm run build &&'),'qualification must follow full client+server suites after Rust front compilation and before build'
assert 'export STAMP_VERSION="$NOEVIA_SHA" DAV_PARSE_WASM_REQUIRED=1' in s
assert 'g.name==="qualification"&&(c.skipped!==0||c.todo!==0)' in s,'qualification must fail closed on skip/todo'
workflow=Path(sys.argv[2]).read_text()
job=workflow.split('  deploy-tests:',1)[1]
checkout=re.search(r"- uses: actions/checkout@v4\n        if: ([^\n]+)",job)
guard=re.search(r"- run: bash deploy/tools/test-code-actions-qualification.sh\n        if: ([^\n]+)",job)
assert checkout and guard and checkout.group(1)==guard.group(1)=="env.RUN_JOB == 'true'",'guard condition must match required checkout condition'
assert "- 'deploy/**'" in workflow and "- 'build/**'" in workflow and "- '.github/workflows/**'" in workflow,'qualification changes must trigger deploy job'
print('full-image qualification and checkout/guard condition parity verified')
PYGUARD
