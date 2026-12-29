# documentation site

Documentation sources live in [`../docs`](../docs/index.md). This directory contains the **MkDocs Material** configuration that renders them as a static documentation site for GitHub Pages.

```text
site/
├── mkdocs.yml          MkDocs config
├── requirements.txt    Python dependencies
└── dist/               build output
```

## Local preview

```bash
python -m venv .venv
. .venv/bin/activate
pip install -r site/requirements.txt
mkdocs serve -f site/mkdocs.yml
```

## Strict build

```bash
mkdocs build --strict -f site/mkdocs.yml
# output: site/dist
```

Set `MKDOCS_SITE_URL` when building for a project GitHub Pages site, for example:

```bash
MKDOCS_SITE_URL="https://<owner>.github.io/<repo>/" mkdocs build --strict -f site/mkdocs.yml
```

## GitHub Pages

`.github/workflows/docs.yml` builds the site on pushes touching `docs/`, `site/` or the workflow itself, and deploys `site/dist` with GitHub Pages Actions. In repository settings, set **Pages → Build and deployment → Source** to **GitHub Actions**.
