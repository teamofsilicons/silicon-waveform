# Waveform documentation site

Last updated: 2026-12-26

The site `docs.waveform.teamofsilicons.com`, for people who use Waveform or build with it. The text is not here: it is the
Markdown in [`../docs`](../docs).

## How it works

`build.mjs` turns every page of `docs/` into HTML in `dist/`, with the menu, and adds `openapi.yaml`, `llms.txt`,
`llms-full.txt` and the sitemap. `docs/history/` and `docs/migration/` are left out. `check.mjs` then looks for broken links
and missing sections.

## Run and test it

Needs Node 24.

```sh
npm ci
npm run build
npm run check
```

## Settings and addresses

No settings. The site's own address is at the top of `build.mjs`; `vercel.json` holds the security headers.

## Where data is kept

Nowhere: it is a set of files. `dist/` is made new on every build and is not in Git.

## Things that surprise people

- Merging does not publish the site. Someone sends `dist` to the Vercel project `silicon-waveform-docs`
  ([steps](../docs/development.md#publishing-docs)).
- A new page must also be added to `groups` in `build.mjs`, or it is not in the menu.
