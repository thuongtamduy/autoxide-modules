# AGENTS.md

Rules for AI agents of any tool. The full rules (Vietnamese) are in [`CLAUDE.md`](CLAUDE.md); if the two differ,
`CLAUDE.md` wins.

- **What this is:** business modules on top of the Autoxide core (`thuongtamduy/autoxide`), one crate per
  module in `modules/<name>`, and the server in `server/` that runs the core plus these modules. What each
  module covers: `docs/MODULES.md`. Licence: PolyForm Shield 1.0.0 (`LICENSE.md`). Decisions: `docs/DECISIONS.md`. Needs from the core: `docs/CORE-REQUESTS.md`.
- **Rule one:** everything that touches the database works on **both SQLite and PostgreSQL**, with tests on both.
- **Rule two:** follow Vietnamese law (e-commerce, personal data, tax, e-invoices, payments); write the legal basis
  in `docs/DECISIONS.md`. Never hold buyers' money: payments go through a licensed partner.
- **Modules follow business areas, not screens.** Admin and website are separate repositories calling one API.
  Never change the core; a capability that is industry-neutral, needed by two or more modules and fits the core goes
  to `docs/CORE-REQUESTS.md` instead of into a module.
- **Shared code** lives in `modules-common/` (a plain crate, not a module): only what two or more modules need under the
  same rule (slugs, accent folding, language settings, unit scope). No tables, routes, permissions, events, migrations,
  error codes or client messages there, and no dependency on a module.
- **Money arithmetic** (rounding, splitting, tax, discounts, exchange, unit prices) lives in `modules-money/`; modules call it and never write their own (`docs/MONEY.md`).
- **Core rules apply** (see the core's `CLAUDE.md` and `docs/MODULE_GUIDE.md` at the pinned revision): a module owns
  its `<module>_…` tables, talks to other modules only through their `api` traits, records events in the same
  transaction, keeps logic in the service, documents every route (`#[endpoint]`), checks permissions (never role
  names), UUIDv7 ids, integer money, UTC time, keyset-paged lists, no `unwrap` / `unsafe` outside tests.
- **Core upgrades:** the core is pinned in one place (the `autoxide*` lines of `Cargo.toml`, one tag); use only its
  stable Rust API (no `autoxide_kernel::unstable::…`); upgrade with `scripts/upgrade-core.sh` and
  `docs/UPGRADING-CORE.md`.
- **Every module has MCP tools** for what its REST endpoints do, with the same permissions. Content scanning, notifications,
  import and export, search and dashboard figures are optional: add them when they are needed.
- **Done means** `./check.sh` is green (format, `cargo autoxide check modules`, clippy, build, tests on SQLite) and CI is green,
  which adds PostgreSQL. New code has tests that run on both databases. Locally run SQLite only; use PostgreSQL there
  (`POSTGRES_URL`) only to debug a failure that SQLite does not show.
- **CI on a branch** (`workflow_dispatch`) tests only the crates you touched and those that use them; pass `full=true`
  to run everything. `main` runs everything, unless a full run was already green on the very same tree.
- **Cargo by hand:** always pass `--all-targets`; skip `cargo check` when clippy (or `./check.sh`) runs next.
- **Never:** plans, task lists or unfixed security problems (this repository is public), secrets or real personal data in git, AI model names in commits, force-push, tags or releases unless
  asked. Public docs (OpenAPI, `///` on handlers and schemas) are English; internal docs are Vietnamese.
