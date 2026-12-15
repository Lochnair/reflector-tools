# reflector-tools

The code behind the [reflector registry](https://github.com/Lochnair/reflectors).

- `reflector-core` reads node files and the generated `registry.json`.
- `reflector-prober` tests the reflectors in pull requests, rechecks the whole list every hour and opens an issue when a node has been down for two weeks.
- `reflector-site` will be the website. For now it only shows that the Rust code runs on bunny.net.

## Testing your own node file

```sh
cargo build --release
sudo target/release/reflector-prober check nodes/you/server.toml
```

Pinging needs root. Without it, only IRTT endpoints are tested.

## Running the prober

`reflector-prober run` needs a GitHub App on the registry repository, with read access to contents and pull requests and write access to checks and issues. It keeps its results in a bunny.net storage zone.

| Variable | |
|---|---|
| `GITHUB_APP_ID` | |
| `GITHUB_APP_PRIVATE_KEY` | PEM text, with `\n` for line breaks if needed |
| `BUNNY_STORAGE_ZONE` | |
| `BUNNY_STORAGE_KEY` | The zone's password |
| `BUNNY_STORAGE_HOST` | `storage.bunnycdn.com` unless the zone's main region is elsewhere |
| `REGISTRY_REPO` | `Lochnair/reflectors` by default |
| `MAINTAINERS` | GitHub logins that may change any node, separated by commas |

Add `--dry-run` to do a single round that prints what it would post and writes `registry.json` to the current directory. That needs no credentials.

The image is `ghcr.io/lochnair/reflector-prober`. It needs host networking and the `NET_RAW` capability.
