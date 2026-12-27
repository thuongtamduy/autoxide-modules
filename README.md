# autoxide-modules

Business modules for the [Autoxide](https://github.com/thuongtamduy/autoxide) backend core, and a server that runs the core plus these
modules. Rust, REST + OpenAPI and MCP, on SQLite or PostgreSQL 19. Version 0.x: anything can still change.

| Path                 | Content                                                                 |
| -------------------- | ----------------------------------------------------------------------- |
| `modules/content`    | Posts, pages, categories, tags, authors (`/api/v1/content`)             |
| `modules/menus`      | Website menus (`/api/v1/menus`)                                         |
| `modules/engage`     | Forms, newsletters, comments (`/api/v1/engage`)                         |
| `modules/catalog`    | Products, variants, prices, brands (`/api/v1/catalog`)                  |
| `modules/customers`  | Customers, addresses, groups, loyalty points and tiers (`/api/v1/customers`) |
| `modules/inventory`  | Warehouses, stock, holds, lots (`/api/v1/inventory`)                    |
| `modules/orders`     | Carts, checkout, orders, payments, returns (`/api/v1/orders`)           |
| `modules/promotions` | Promotions, discount codes, legal limits (`/api/v1/promotions`)         |
| `modules/shipping`   | Delivery fees, parcels, carriers, cash on delivery (`/api/v1/shipping`) |
| `modules/moderation` | Scans content by keyword or with your own AI key (`/api/v1/moderation`) |
| `modules-common/`    | Code shared by the modules (not a module)                               |
| `modules-money/`     | Money arithmetic: rounding, tax, discounts ([guide](docs/MONEY.md))     |
| `server/`            | The program: the official modules of the core plus the modules here     |
| `docs/`              | Decisions, module coverage, core upgrades (Vietnamese)                  |

## Run

Needs Rust (the toolchain of `rust-toolchain.toml` installs itself).

```bash
cp .env.example .env
cargo run -p server -- migrate up
cargo run -p server -- serve
```

The API description is at `http://127.0.0.1:8080/api/v1/openapi.json`.

## Check

```bash
cargo install --locked --git https://github.com/thuongtamduy/autoxide $(scripts/core-ref.sh) autoxide-cli
./check.sh                                                                 # SQLite
POSTGRES_URL=postgres://user:password@127.0.0.1:5432/postgres ./check.sh   # and PostgreSQL 19
```

Rules for AI agents: [`AGENTS.md`](AGENTS.md).

## Licence

[PolyForm Shield 1.0.0](LICENSE.md): you may use, change and share this code, also in your business, but not to provide a product that
competes with it. Copies must carry the licence and the notice in [`NOTICE`](NOTICE). The licence text decides; this is only a summary. To
use it in a competing product, ask for a separate licence. This is source-available, not open source. The Autoxide core itself is `MIT OR Apache-2.0`.

Compliance features follow Vietnamese law as read by the authors' tools; they are not legal advice.
