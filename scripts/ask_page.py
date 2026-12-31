"""Asks a started app's server for its first page, as the app's window does.

Usage: ask_page.py <port>…

The page is what `/` leads to on the same address. It must have something in it,
and every script, style and picture that it names must be there. Ends with 0 if so, with 1 if it
is broken, and with 2 if none of the ports has a page yet: ask again."""

import sys
import urllib.error
import urllib.request
from html.parser import HTMLParser
from http.client import HTTPException
from http.cookiejar import CookieJar
from urllib.parse import urljoin, urlsplit

REDIRECTS = {301, 302, 303, 307, 308}
LINKS = {"stylesheet", "icon", "modulepreload", "preload", "manifest"}
# What a page can have and still show nothing, if it comes before the body.
HEAD = {"html", "head", "title", "base", "meta", "link", "style", "script", "noscript", "template"}


class Broken(Exception):
    pass


class Stay(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_):
        return None


class Page(HTMLParser):
    """The files a page names, and if there is anything in its body."""

    def __init__(self):
        super().__init__()
        self.found = []
        self.inside = None
        self.in_body = self.has_content = False

    def handle_data(self, data):
        if data.strip() and self.inside not in HEAD - {"html", "head"}:
            self.has_content = True

    def handle_endtag(self, tag):
        self.inside = None

    def handle_starttag(self, tag, attrs):
        self.inside = tag
        if tag == "body":
            self.in_body = True
        elif self.in_body or tag not in HEAD:
            self.has_content = True
        attrs = dict(attrs)
        name = attrs.get("src") if tag in ("script", "img") else None
        if tag == "link" and LINKS & set((attrs.get("rel") or "").lower().split()):
            name = attrs.get("href")
        if name:
            self.found.append(name)


def get(opener, url):
    """The status, the headers and what it has."""
    try:
        with opener.open(urllib.request.Request(url, headers={"Accept": "text/html,*/*"}), timeout=30) as answer:
            return answer.status, answer.headers, answer.read()
    except urllib.error.HTTPError as answer:
        with answer:
            return answer.code, answer.headers, b""


def ask(port):
    """What it found, or None if there is no page at this port, or not yet."""
    base = url = f"http://127.0.0.1:{port}/"
    # A page may be led to with a cookie, as after signing in.
    opener = urllib.request.build_opener(Stay, urllib.request.HTTPCookieProcessor(CookieJar()))
    for _ in range(10):
        status, headers, body = get(opener, url)
        if status not in REDIRECTS:
            break
        url = urljoin(url, headers.get("Location", ""))
        if urlsplit(url)[:2] != urlsplit(base)[:2]:
            raise Broken(f"{base} leads away, to {url}")
    else:
        raise Broken(f"{base} leads from one address to the next for ever")
    # Not a page: a port for something else, such as stopping the server. And a
    # server may say that it is still starting.
    if status == 503 or (url == base and 400 <= status < 500):
        return None
    if status != 200:
        raise Broken(f"{url} answers {status}")
    if headers.get_content_type() != "text/html":
        return None
    page = Page()
    page.feed(body.decode(headers.get_content_charset("utf-8"), "replace"))
    page.close()
    if not page.has_content:
        raise Broken(f"{url} answers 200, but the page is empty")
    files = {urljoin(url, name) for name in page.found}
    files = sorted(f for f in files if urlsplit(f)[:2] == urlsplit(base)[:2])
    for file in files:
        status = get(opener, file)[0]
        if status != 200:
            raise Broken(f"{url} names {file}, which answers {status}")
    if not files:
        return f"{url} answers 200\nNOTE: the page names no script, style or picture of its own, so none was looked at"
    return f"{url} answers 200, and so do the {len(files)} files it names"


def main(*ports, say=print):
    for port in ports:
        try:
            found = ask(port)
        except Broken as why:
            say(f"The app's page is broken: {why}")
            return 1
        except (OSError, HTTPException):
            continue  # Not listening yet or no longer, or it is not a web server.
        if found:
            say(found)
            return 0
    return 2


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
