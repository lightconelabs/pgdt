# Pagodite

A PagerDuty CLI, abbreviated `pgdt`. Prints JSON, pipes well into `jq`.

## Install

```sh
brew install lightconelabs/tap/pgdt
```

## Usage

```sh
export PAGERDUTY_TOKEN=<your REST API token>
export PAGERDUTY_API_URL=https://api.eu.pagerduty.com  # EU accounts only

pgdt me                            # the authenticated user
pgdt incidents --status triggered  # open incidents
pgdt oncalls --earliest            # who is on call now
pgdt services --query api          # services matching "api"
```

## Development

The `pagerduty-api` crate generates a full client from PagerDuty's
[OpenAPI spec](https://github.com/PagerDuty/api-schema) with
[progenitor](https://github.com/oxidecomputer/progenitor). The spec is not
progenitor-clean; `crates/pagerduty-api/build.rs` patches it in memory before
generation. To update the spec, replace `crates/pagerduty-api/openapi.json`
and rebuild.
