# astro-diagnostics for Node.js

Check an Astro site for broken links, unused imports and other issues.
This private preview comes as a `.tgz` file. It includes the native CLI and
runs offline without Rust, install scripts or extra npm dependencies.

## Check your site

Download the `astro-diagnostics-npm` artifact from a successful
**npm preview** workflow run and unzip it. From your Astro project, set
`archive` to the absolute path of the resulting file. The examples use a
POSIX shell.

```sh
archive=/path/to/astro-diagnostics-0.0.3-preview.tgz
npx --offline --yes "file:$archive" check
```

The CLI checks the current directory. To inspect a different project, add
its path after `check`. To keep the CLI in your project, run
`npm install --save-dev "$archive"` and then `npx astro-diagnostics check`.
Keep the archive accessible to anyone who reinstalls the dependency.

The preview selects a binary for macOS (Apple Silicon or Intel), Linux
(glibc on arm64 or x64), or Windows (x64). The local build below includes
only the build machine's platform.

## Try a regression and a fix

From this repository root, run the heading example with the same archive.

```sh
npx --offline --yes "file:$archive" diff --base examples/base --head examples/head
npx --offline --yes --package="$archive" -- node examples/session.mjs astro-diagnostics
```

The diff reports one new warning and one unchanged warning. The session
checks the link after each edit and prints exit codes 0, 1, then 0.

## Build and test locally

The build machine needs Rust, Node.js and npm. From the repository root, run

```sh
archive="$(node npm/pack.mjs)"
node npm/verify.mjs "$archive"
```

The first command builds the locked CLI and prints the path to a local
archive under Cargo's target directory. The second uses a temporary Astro
project and an empty npm cache. It tests offline execution, installation,
JSON output, sessions, exit codes and the missing-binary error.

The workflow reads the runners and Rust targets from `npm/targets.json`.
It runs `node npm/pack.mjs --stage target/native` on each runner.
It collects the five binaries in one directory and runs
`node npm/pack.mjs --bundle target/native`. Each runner tests the same
archive. The package is marked private and the workflow never publishes it.
