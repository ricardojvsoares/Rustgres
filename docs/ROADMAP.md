# Roadmap

What is planned for Rustgres, in order. The reasons are in the
[design](superpowers/specs/2026-12-23-roadmap-design.md), and the starting point
is in the [audit](superpowers/specs/2026-12-23-roadmap-audit.md).

Rustgres is free for everyone, without registration, limits or a licence key.

**Status:** Planned, Auditing, In progress, Ready for review, PR opened, Merged,
Blocked. Each pull request updates its own row.

## Stage 0: foundation

| Task | Priority | Branch | PR | Status | Depends on | Tests |
|---|---|---|---|---|---|---|
| Audit, roadmap and architecture | High | `docs/roadmap-and-audit` | [#5](https://github.com/ricardojvsoares/Rustgres/pull/5) | Merged | | None needed |
| Finish or undo work when the browser leaves | Critical | `fix/abandoned-transactions` | [#6](https://github.com/ricardojvsoares/Rustgres/pull/6) | Merged | | Server |
| Cancel between the statements of a script | High | `fix/cancel-between-statements` | [#7](https://github.com/ricardojvsoares/Rustgres/pull/7) | Merged | Previous row | Server |
| Upgrade stored data one version at a time | High | `fix/store-upgrade-steps` | [#8](https://github.com/ricardojvsoares/Rustgres/pull/8) | Merged | | Server |
| Copy staged NULLs and large selections correctly | High | `fix/grid-copy` | [#9](https://github.com/ricardojvsoares/Rustgres/pull/9) | Merged | | Unit, browser |

## Phase 1: everyday use

| Feature | Priority | Branches | PR | Status | Depends on | Remaining |
|---|---|---|---|---|---|---|
| 1.1 [Import CSV, JSON and JSONL](superpowers/specs/2026-12-23-import-design.md) | Critical | `feature/import-csv-json-1-parser` to `-5-new-table` | [#11](https://github.com/ricardojvsoares/Rustgres/pull/11), [#17](https://github.com/ricardojvsoares/Rustgres/pull/17), [#19](https://github.com/ricardojvsoares/Rustgres/pull/19), [#21](https://github.com/ricardojvsoares/Rustgres/pull/21), [#24](https://github.com/ricardojvsoares/Rustgres/pull/24) | Merged | | Nothing |
| 1.2 [Data grid: paste, fill, undo and redo, columns, value editors](superpowers/specs/2026-12-24-data-grid-design.md) | Critical | `refactor/grid-modules`, then `feature/data-grid-…` | | In progress | Grid copy fix | Fill, undo, columns, editors, unique keys. Copying is done: whole values, as text, CSV, JSON or `INSERT`. So is pasting, which is released together with undo |
| 1.3 [SSH tunnels](superpowers/specs/2026-12-24-ssh-tunnels-design.md) | High | `feature/ssh-tunnels-1-canceller` to `-5-…` | | In progress | Stored data fix | Tunnel, stored secrets, form, jump hosts |
| 1.4 [More export formats](superpowers/specs/2026-12-24-export-formats-design.md) | Medium | `feature/export-formats-…` | | Planned | | All |

## Phase 2: the server

| Feature | Priority | Branches | PR | Status | Depends on | Remaining |
|---|---|---|---|---|---|---|
| 2.1 Activity and locks | Critical | `feature/postgres-activity-monitor-…` | | Planned | | Design, all |
| 2.2 Visual explain | High | `feature/visual-explain-…` | | Planned | | Design, all |
| 2.4 Table and index statistics | High | `feature/table-statistics-…` | | Planned | | Design, all |
| 2.3 Schema comparison and migration SQL | High | `feature/schema-diff-…` | | Planned | 2.4 | Design, all |
| PgBouncer: session pooling tested, transaction pooling explained | Medium | `feature/pgbouncer-compatibility` | | Planned | | Design, all |

## Phase 3: productivity

| Feature | Priority | Branches | PR | Status | Depends on | Remaining |
|---|---|---|---|---|---|---|
| 3.0 Query parameters | High | `feature/query-parameters-…` | | Planned | | Design, all |
| 3.1 Snippets and templates | High | `feature/sql-snippets-…` | | Planned | 3.0 | Design, all |
| 3.2 Parameter sets | High | `feature/parameter-sets-…` | | Planned | 3.0 | Design, all |
| 3.3 Charts of results | Medium | `feature/result-visualizations-…` | | Planned | | Design, all |
| 3.4 Pivot tables | Medium | `feature/pivot-tables-…` | | Planned | | Design, all |
| 3.5 Comparing results | Medium | `feature/query-comparison-…` | | Planned | | Design, all |
| 3.6 Diagram: pictures, search, opening tables | Medium | `feature/schema-diagram-…` | | Planned | | Design, all |

## Phase 4: teams

Not decided. Accounts, workspaces, roles, sharing and audit logs would be
optional and would not take anything away from the free edition. Nothing is built
before the licence terms are written down and legally reviewed.
