#!/usr/bin/env python3
"""Headless Blender (bpy) worker for Colab Dashboard -- placeholder.

This stub only fixes the command-line contract and the `/health` shape so the dashboard can
embed, upload and launch it. Every route other than `/health` is unavailable and `/health`
reports a permanent boot error, so a start fails cleanly instead of hanging. The real worker
(job queue, bpy daemon, Drive files, worker-token auth) replaces this file.

Command line (all accepted so the dashboard launch never crashes on an unknown flag):
  --host --port --model --cache-dir --token-file --token-upload
"""

from __future__ import annotations

import argparse
import os
from typing import Any, Dict, List, Optional

NOT_IMPLEMENTED_ERROR = "blender worker not implemented"


def health_payload() -> Dict[str, Any]:
    return {
        "status": "error",
        "loaded": False,
        "stage": "error",
        "percent": None,
        "detail": None,
        "error": NOT_IMPLEMENTED_ERROR,
    }


def parse_args(argv: Optional[List[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Colab Dashboard Blender worker (stub)")
    parser.add_argument("--host", default=os.environ.get("HOST", "127.0.0.1"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("PORT", "8000")))
    # `blender/<version>` from the catalog's hf_repo, e.g. `blender/5.2.5`.
    parser.add_argument("--model", default=os.environ.get("MODEL_REPO", "blender/5.2.5"))
    parser.add_argument("--cache-dir", default="")
    parser.add_argument("--token-file", default="/run/colab-blender/token")
    parser.add_argument("--token-upload", default="/run/colab-blender/token.upload")
    return parser.parse_args(argv)


def build_app() -> Any:
    from fastapi import FastAPI
    from fastapi.responses import JSONResponse

    app = FastAPI(title="Colab Dashboard Blender worker (stub)")

    @app.get("/health")
    def health() -> Dict[str, Any]:
        return health_payload()

    @app.api_route(
        "/{path:path}", methods=["GET", "POST", "PUT", "DELETE", "PATCH"], include_in_schema=False
    )
    def not_ready(path: str) -> Any:
        return JSONResponse(
            status_code=503,
            content={
                "error": {
                    "code": "not_ready",
                    "message": NOT_IMPLEMENTED_ERROR,
                    "retryable": False,
                }
            },
        )

    return app


def main(argv: Optional[List[str]] = None) -> None:
    args = parse_args(argv)
    import uvicorn

    uvicorn.run(build_app(), host=args.host, port=args.port, log_level="info")


if __name__ == "__main__":
    main()
