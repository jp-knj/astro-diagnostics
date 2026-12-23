#!/usr/bin/env node
const { spawnSync } = require("node:child_process");
const { existsSync, readdirSync } = require("node:fs");
const { join } = require("node:path");

function resolveBinary() {
  const target = `${process.platform}-${process.arch}`;
  const directory = join(__dirname, "native");
  const binary = join(directory, target + (process.platform === "win32" ? ".exe" : ""));
  if (!existsSync(binary)) {
    const available = existsSync(directory) ? readdirSync(directory).join(", ") : "none";
    throw new Error(`No binary for ${target} in this package. Included builds: ${available}.`);
  }
  if (process.platform === "linux" && !process.report.getReport().header.glibcVersionRuntime) {
    throw new Error("This Linux build requires glibc. Use a glibc-based system or build from source.");
  }
  return binary;
}

function run(args) {
  const binary = resolveBinary();
  if (args.length === 1 && ["--version", "-V"].includes(args[0])) {
    const { name, version } = require("./package.json");
    console.log(`${name} ${version}`);
    return;
  }
  const result = spawnSync(binary, args, { stdio: "inherit" });
  if (result.error) throw result.error;
  if (result.signal) process.kill(process.pid, result.signal);
  else process.exitCode = result.status;
}

try {
  run(process.argv.slice(2));
} catch (error) {
  console.error(`astro-diagnostics: ${error.message}`);
  process.exitCode = 2;
}
