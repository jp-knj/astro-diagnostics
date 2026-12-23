// Run with `node examples/session.mjs`. All edits happen in a temporary copy.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { copyFile, cp, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const site = await mkdtemp(join(tmpdir(), "trail-notes-"));
try {
  await cp(new URL("./base/", import.meta.url), site, { recursive: true });
  await runSession(site);
} finally {
  await rm(site, { recursive: true, force: true });
}

async function runSession(root) {
  const args = ["session", root, "--rule", "broken-link-fragment", "--fail-on", "warning"];
  const [command, ...prefix] = process.argv[2]
    ? [process.argv[2]]
    : ["cargo", "run", "--quiet", "--locked", "--"];
  const child = spawn(command, [...prefix, ...args], {
    cwd: new URL("../", import.meta.url),
    stdio: ["pipe", "pipe", "inherit"],
  });
  const replies = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const closed = once(child, "close");

  // Send one JSON line and wait for its complete report before the next edit.
  async function check(label, request) {
    child.stdin.write(JSON.stringify(request) + "\n");
    const { value, done } = await replies.next();
    if (done) throw new Error("Session ended before replying");
    const { error, exit_code, report, update } = JSON.parse(value);
    if (error) throw new Error(error);
    const work = update ? `reparsed ${update.reparsed}` : "initial check";
    console.log(`${label} (${work}, exit ${exit_code})`);
    for (const { path, line, message } of report.diagnostics) {
      console.log(`  ${path}:${line} ${message}`);
    }
  }

  try {
    await check("Open site", { op: "refresh" });

    const guide = "src/pages/guide.md";
    await copyFile(new URL(`./head/${guide}`, import.meta.url), join(root, guide));
    await check("Rename heading", { op: "update", paths: [guide] });

    const index = "src/pages/index.md";
    const page = await readFile(join(root, index), "utf8");
    await writeFile(join(root, index), page.replace("#what-to-pack", "#packing-list"));
    await check("Fix link", { op: "update", paths: [index] });
  } finally {
    child.stdin.end();
    const [code] = await closed;
    if (code !== 0) throw new Error(`Session exited with code ${code}`);
  }
}
