"""Stands in for the user's browser: follow the redirects to the last page.

Usage: browser.py CERTIFICATE PAGE URL. It writes the page to the file PAGE.
"""

from pathlib import Path
import ssl
import sys
import urllib.error
import urllib.request

certificate, page, url = sys.argv[1:]
context = ssl.create_default_context(cafile=certificate)
try:
    with urllib.request.urlopen(url, timeout=20, context=context) as response:
        text = response.read().decode()
except urllib.error.HTTPError as error:
    text = error.read().decode()
Path(page).write_text(text)
