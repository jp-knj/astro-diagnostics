// Exercise the packed CLI through npm in a fresh Astro project and empty cache.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFile, cp, mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const archive = process.argv[2];
if (!archive) throw new Error("Usage: node npm/verify.mjs ARCHIVE.tgz");
const temp = await mkdtemp(join(tmpdir(), "astro npm "));
const project = join(temp, "base");
const windows = process.platform === "win32";
const pkg = join(project, "node_modules", "astro-diagnostics");
const cli = windows ? "node_modules\\.bin\\astro-diagnostics.cmd" : "./node_modules/.bin/astro-diagnostics";

function run(command, args, status = 0, input = "") {
  const result = spawnSync(command, args, {
    cwd: project,
    env: { ...process.env, npm_config_cache: join(temp, "cache") },
    shell: windows,
    encoding: "utf8",
    input,
    timeout: 30_000,
  });
  if (result.error) throw result.error;
  assert.equal(result.status, status, `${command} ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result;
}

async function installPreview() {
  await cp(new URL("../examples/base/", import.meta.url), project, { recursive: true });
  await cp(new URL("../examples/head/", import.meta.url), join(temp, "head"), { recursive: true });
  await writeFile(join(project, "package.json"), '{"private":true}\n');
  await copyFile(archive, join(project, "preview.tgz"));

  const flags = ["--offline", "--ignore-scripts", "--no-audit", "--no-fund"];
  const preview = run("npx", [...flags, "--yes", "file:./preview.tgz", "--version"]);
  run("npm", ["install", ...flags, "./preview.tgz"]);
  const manifest = JSON.parse(await readFile(join(pkg, "package.json"), "utf8"));
  assert.equal(manifest.private, true);
  assert.equal(manifest.scripts, undefined);
  assert.equal(preview.stdout.trim(), `astro-diagnostics ${manifest.version}`);
  return preview.stdout.trim();
}

function verifyReports() {
  const check = JSON.parse(run(cli, ["check", "--json", "-"]).stdout);
  assert.deepEqual(check.diagnostics.map(d => d.rule), ["heading-level-skipped"]);
  const diff = JSON.parse(run(cli, ["diff", "--base", ".", "--head", "../head",
    "--json", "-", "--fail-on", "warning"], 1).stdout);
  assert.deepEqual(diff.changes.map(c => [c.kind, c.diagnostic.rule]), [
    ["new", "broken-link-fragment"], ["unchanged", "heading-level-skipped"],
  ]);
  run(cli, ["check", "--invalid-option"], 2);

  const session = run(cli, ["session"], 0, '{"op":"refresh"}\n{"op":"refresh"}\n');
  const replies = session.stdout.trim().split("\n").map(line => JSON.parse(line));
  assert.deepEqual(replies.map(reply => reply.report), [check, check]);
}

try {
  const version = await installPreview();
  verifyReports();
  await rename(join(pkg, "native"), join(pkg, "missing"));
  assert.match(run(cli, ["check"], 2).stderr, /No binary for/);
  console.log(`Verified ${version} on ${process.platform}-${process.arch}`);
} finally {
  await rm(temp, { recursive: true, force: true });
}
