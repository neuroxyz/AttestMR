# URL slugs

Marketing wants readable article URLs. Add `slugify(title)` in `app/slugify.py`.

- Lower-case ASCII letters and digits are kept; everything else becomes a separator.
- Runs of separators become a single `-`; no `-` at the start or end.
- Accented Latin letters lose their accents (`é` becomes `e`).
- At most 60 characters, cut at a `-` boundary when possible.
- A title with nothing usable gives `"untitled"`.
