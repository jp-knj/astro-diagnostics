# A renamed heading breaks a link

The [base guide](base/src/pages/guide.md) calls a section **What to pack**.
The [updated guide](head/src/pages/guide.md) calls it **Packing list**.
Both home pages still link to `./guide/#what-to-pack`.

Run the commands below from the repository root with Rust installed.
Cargo builds the CLI on the first run. You can skip installing Astro and
building the site. Only the session example needs Node.js.

With a [prebuilt npm tarball](../npm/README.md), you can run the same
examples without Rust. Follow the tarball instructions to run `check`,
`diff` and the session demo.

## 1. Find the broken link

```sh
cargo run --quiet --locked -- check examples/head
```

The CLI reports two warnings in [index.md](head/src/pages/index.md).

| Line | Rule | Fix |
| --- | --- | --- |
| 3 | `broken-link-fragment` | Change `./guide/#what-to-pack` to `./guide/#packing-list`. |
| 5 | `heading-level-skipped` | Change `### Route updates` to `## Route updates` so it follows the page's `#` heading. |

The default failure threshold is `error`, so this command exits with 0.
To share a report, add `--html target/trail.html --json target/trail.json`.
Keep the sample files as they are for the next steps.

## 2. Find what changed in a pull request

```sh
cargo run --quiet --locked -- diff --base examples/base --head examples/head
```

```text
1 new, 0 worsened, 0 improved, 1 unchanged
```

Only the broken link is new. The terminal hides the existing heading warning.
Add `--json -` to see both entries and their change kinds.

If CI checks out only the pull request, save the base report once and pass
it to the next job as an artifact. These commands simulate both jobs locally.

```sh
cargo run --quiet --locked -- check examples/base --save-baseline target/trail-base.json
cargo run --quiet --locked -- check examples/head --baseline target/trail-base.json --fail-on warning
```

**Expect exit code 1 on the second command.** The new warning fails the
check. Replace `examples/head` with `examples/base` in that command and it
exits with 0, even though the old warning is still present.

## 3. Recheck on save from Node.js

```sh
node examples/session.mjs
```

The [client](session.mjs) runs the fragment rule in one CLI process. It
copies the base site to a temporary directory, applies the heading edit,
fixes the link, then removes the copy. It uses only Node.js built-ins.

```text
Open site (initial check, exit 0)
Rename heading (reparsed 1, exit 1)
  src/pages/index.md:3 Link fragment `#what-to-pack` does not match any heading or anchor id in `src/pages/guide.md`.
Fix link (reparsed 1, exit 0)
```

The editor sends one JSON line per save and reads one reply before the
next edit. These are the three requests in the demo.

```jsonl
{"op":"refresh"}
{"op":"update","paths":["src/pages/guide.md"]}
{"op":"update","paths":["src/pages/index.md"]}
```

Only `guide.md` changed on the first save. The session remembers which pages
link to it, so the warning appears on `index.md`. Each reply includes the
full report and its own `exit_code`. In a watcher, send every changed path
since the last successful reply. Use [`refresh`](../docs/cli.md#repeated-checks)
if you might have missed an event.

## 4. Inspect what the CLI reused

```sh
cargo run --quiet --locked -- diff --base examples/base --head examples/head --profile
```

Look for `reparsed=1` under `head_refresh` and `retained=1` under
`head_check` → `analysis` → `rules`. The CLI parsed one changed file and
kept the existing heading warning. Add `--profile-json target/trail-profile.json`
for [per-rule timings and page counts](../docs/cli.md#profile-a-run).

## Use it in an Astro project

Once the [CLI is on your PATH](../docs/cli.md), add a script to your
project's `package.json` and run `npm run check:site` from the project root.

```json
{
  "scripts": {
    "check:site": "astro-diagnostics check . --fail-on warning"
  }
}
```

Run the script after `astro build` to check the rendered links in a fresh
`dist/` as well. See the [rule list](../docs/cli.md#rules) to narrow the
check with `--rule`.
