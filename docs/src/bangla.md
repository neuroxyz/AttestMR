# Bangla support

Business documents can be in Bangla, English or both.

- Each paragraph's language is detected from its script and a language
  detector. Bangla text is kept as written: it is never translated
  silently.
- With `team_language = "bn"`, or when the documents are in Bangla, the
  spec is bilingual. Each requirement has an English and a Bangla title,
  and `SPEC.md` shows both. The cited source text stays in its original
  language, and machine translations are marked as such.
- The behaviour summary in the merge request report is written in English
  and Bangla.

```sh
attestmr ingest brief.md --lang bn
```
