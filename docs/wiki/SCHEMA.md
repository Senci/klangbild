---
title: Wiki schema
type: meta
updated: 2026-12-31
sources: []
---

# Wiki schema

This wiki is the project's compiled knowledge, written for agents and people. It follows the LLM wiki pattern: sources stay fixed, pages are kept current, and the log records what happened.

## Layers

| Layer | Where | Rule |
|---|---|---|
| Sources | `docs/research/` | Dated evidence. Do not rewrite findings; put corrections in a wiki page. Exception: `signal.md` also specifies the measurements, so new formulas and acceptance values are added there. |
| Wiki | `docs/wiki/` | Current understanding. Edit freely and keep it true. |
| Rules | `AGENTS.md`, this page | How to work and how to maintain the wiki. |

When they disagree: code and tests, then [decisions](decisions.md), then other wiki pages, then research.

## Pages

- Frontmatter: `title`, `type` (`meta`, `status`, `log`, `decision`, `concept`, `guide`), `updated`, `sources` (paths from the repository root, or `[]`).
- Use relative Markdown links, not `[[wikilinks]]`, so that GitHub and every editor can follow them.
- List every page in [index](index.md). Keep pages under 200 lines.
- Link to a formula or type instead of copying it. One fact has one home.
- Mark what has not been checked as **Unverified**. Say how a verified claim was checked.
- Add a page only when a topic no longer fits an existing one.
- [Status](status.md) describes the present. What was done and when belongs in the [log](log.md).

## When to update

| Event | Update |
|---|---|
| Feature, fix or finding lands | Affected page, [status](status.md), [log](log.md) |
| An idea is raised, built or dropped | [roadmap](roadmap.md) |
| A source file is added, moved or removed | [architecture](../architecture.md) |
| A choice is made or reversed | [decisions](decisions.md), [log](log.md) |
| New research | New file in `docs/research/`, affected pages, [log](log.md) |

## Log format

Append at the bottom, never rewrite old entries; correct them with a new one. Heading: `## YYYY-MM-DD | kind | summary`, where kind is `setup`, `research`, `decision`, `build`, `verify`, `docs` or `release`. Then one to four bullets with facts and links.

`scripts/wiki_lint.py` checks frontmatter, links and their anchors, the index, page length and log order. It runs in `scripts/check.sh` and in CI.
