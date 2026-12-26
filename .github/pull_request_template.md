## What changed

<!-- One paragraph or bullet list: the observable behaviour before vs. after. -->

## Why

<!-- The motivation: bug fix, new feature, performance, correctness. Link related issue if any. -->

## Release (squash → master)

Squash merges use **this PR title + description** as the commit on `master`.

|                    | Convention                                                                                                                |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------- |
| **PR title**       | [Conventional Commits](https://www.conventionalcommits.org/) — e.g. `feat: add repo fuzzy rank`, `fix: handle bare repos` |
| **PR description** | Details, test notes; put `BREAKING CHANGE: …` here when needed                                                            |

### Version

A merged PR counts as a **patch**. Add the label `v::minor` or `v::major` if this one needs more. Leave `version` and `CHANGELOG.md` alone: the release PR changes them ([docs/releasing.md](../docs/releasing.md)).

## Test plan

- [ ] `just precommit` passes (or equivalent CI-green commands on your OS).
- [ ] Manual test: <!-- describe what you ran and what you observed -->

## Notes for reviewers

<!-- Anything tricky, a design decision you made, or areas you'd like extra scrutiny on. -->
