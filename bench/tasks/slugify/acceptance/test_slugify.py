from app.slugify import slugify

def test_basic():
    assert slugify("Hello, World!") == "hello-world"

def test_accents():
    assert slugify("Café Déjà vu") == "cafe-deja-vu"

def test_runs_and_edges():
    assert slugify("  --Big   News--  ") == "big-news"

def test_length_cut_at_word():
    s = slugify("word " * 30)
    assert len(s) <= 60 and not s.endswith("-") and s.startswith("word-word")

def test_untitled():
    assert slugify("!!!") == "untitled"
