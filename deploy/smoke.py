#!/usr/bin/env python3
"""Deployment check: readiness, admin login, lists, and logout."""
import argparse
import json
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", default="http://127.0.0.1:8080")
    parser.add_argument("--username", default="operator")
    parser.add_argument("--password-file", default=".deploy/secrets/admin_password")
    args = parser.parse_args()
    origin = urllib.parse.urlsplit(args.url)
    if origin.scheme not in ("http", "https") or not origin.hostname or origin.username or origin.password or origin.path not in ("", "/") or origin.query or origin.fragment:
        parser.error("--url must be an HTTP(S) origin without credentials or a path prefix")
    opener = urllib.request.build_opener(NoRedirect())

    def request(path, body=None, token=None, method=None):
        headers = {"Accept": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        data = None
        if body is not None:
            headers["Content-Type"] = "application/json"
            data = json.dumps(body).encode()
        req = urllib.request.Request(args.url.rstrip("/") + path, data=data, headers=headers, method=method)
        with opener.open(req, timeout=15) as response:
            data = response.read(1024 * 1024 + 1)
            if len(data) > 1024 * 1024:
                raise RuntimeError("Response size exceeded")
            return json.loads(data) if data else None

    assert request("/ready")["status"] == "ok"
    try:
        request("/api/v1/admin/users")
    except urllib.error.HTTPError as error:
        assert error.code == 401, "Unauthenticated request was not rejected"
    else:
        raise RuntimeError("Unauthenticated admin query succeeded")
    login = request("/api/v1/admin/login", {"username": args.username, "password": Path(args.password_file).read_text().rstrip("\r\n")})
    token = login["access_token"]
    try:
        assert login["user"]["role"] == "admin"
        assert isinstance(request("/api/v1/admin/users?limit=1", token=token)["users"], list)
        assert isinstance(request("/api/v1/admin/devices?limit=1", token=token)["devices"], list)
    finally:
        request("/api/v1/auth/logout", token=token, method="POST")
    print("PASS: readiness, authorization, admin login, user/device lists, logout")


if __name__ == "__main__":
    main()
