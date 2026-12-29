# documentation site

Documentation sources live in [`../docs`](../docs/index.md). This directory contains the **MkDocs Material** configuration that renders them as a static documentation site for GitHub Pages.

- Repository: <https://github.com/WangWindow/clush>
- Published docs: <https://modestwang.cn/clush/>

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

The site URL defaults to `https://modestwang.cn/clush/` (custom domain for this repository). Override it explicitly when needed:

```bash
MKDOCS_SITE_URL="https://modestwang.cn/clush/" mkdocs build --strict -f site/mkdocs.yml
```

## GitHub Pages

`.github/workflows/docs.yml` builds the site on pushes touching `docs/`, `site/` or the workflow itself, and deploys `site/dist` with GitHub Pages Actions. In repository settings, set **Pages → Build and deployment → Source** to **GitHub Actions**.
