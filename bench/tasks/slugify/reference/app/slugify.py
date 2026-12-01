import re
import unicodedata

def slugify(title):
    ascii_title = unicodedata.normalize("NFKD", title).encode("ascii", "ignore").decode()
    slug = re.sub(r"[^a-z0-9]+", "-", ascii_title.lower()).strip("-")
    if len(slug) > 60:
        cut = slug[:60]
        slug = cut.rsplit("-", 1)[0] if "-" in cut else cut
    return slug or "untitled"
