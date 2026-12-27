"""The whole service in a process of its own, for core/server/diary-talk-service.test.cjs: as it is, except that it says on
its output which half answered a request the Rust process was asked first."""
import os

import uvicorn

from agent import rust_forward
from agent.app import app

_forward = rust_forward.ForwardMiddleware._forward


async def _told(self, server, scope, *args, **kwargs):
    reply = await _forward(self, server, scope, *args, **kwargs)
    print("ANSWERED", scope["method"], scope["path"], "rust" if isinstance(reply, tuple) else "python", flush=True)
    return reply


if __name__ == "__main__":
    rust_forward.ForwardMiddleware._forward = _told
    uvicorn.run(app, host="127.0.0.1", port=int(os.environ["DIARY_PORT"]), log_level="warning")
