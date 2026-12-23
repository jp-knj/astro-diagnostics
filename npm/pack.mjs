// Build a local preview, stage one native executable, or bundle all CI builds.
import { execFileSync } from "node:child_process";
import { chmod, copyFile, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { build, workspace } from "./cargo.mjs";
import targets from "./targets.json" with { type: "json" };

const name = "astro-diagnostics";
const { platform, arch } = process;
const host = `${platform}-${arch}`;

function binaryName(target) {
  return target.startsWith("win32-") ? target + ".exe" : target;
}

async function copyExecutable(source, destination) {
  await copyFile(source, destination);
  // Downloaded CI artifacts can lose their executable permissions.
  await chmod(destination, 0o755);
}

async function stageNative(cli, destination) {
  if (!targets[host]) throw new Error(`Unsupported build host: ${host}`);
  const executable = build(cli, name, targets[host].rust);
  await mkdir(destination, { recursive: true });
  await copyExecutable(executable, join(destination, binaryName(host)));
}

async function stageBundle(directory, destination) {
  await mkdir(destination);
  // Require every supported binary and ignore unrelated artifact files.
  for (const target of Object.keys(targets)) {
    const file = binaryName(target);
    await copyExecutable(join(directory, file), join(destination, file));
  }
}

function manifest(cli, bundle) {
  const pkg = {
    name,
    version: `${cli.version}-preview`,
    private: true,
    description: cli.description,
    license: cli.license,
    repository: cli.repository,
    bin: { [name]: "cli.cjs" },
    files: ["cli.cjs", "native"],
  };
  if (!bundle) {
    pkg.version = `${cli.version}-local.${platform}.${arch}`;
    pkg.os = [platform];
    pkg.cpu = [arch];
    if (platform === "linux") pkg.libc = ["glibc"];
  }
  return pkg;
}

async function pack(stage, output, pkg) {
  await copyExecutable(new URL("cli.cjs", import.meta.url), join(stage, "cli.cjs"));
  await copyFile(new URL("../LICENSE", import.meta.url), join(stage, "LICENSE"));
  await copyFile(new URL("README.md", import.meta.url), join(stage, "README.md"));
  await writeFile(join(stage, "package.json"), JSON.stringify(pkg, null, 2) + "\n");
  const result = execFileSync("npm", ["pack", "--offline", "--ignore-scripts", "--json"], {
    cwd: stage,
    encoding: "utf8",
    shell: platform === "win32",
  });
  const [{ filename }] = JSON.parse(result);
  const archive = join(output, filename);
  await copyFile(join(stage, filename), archive);
  return archive;
}

async function main([mode, directory, ...extra]) {
  if (mode !== undefined && (!["--stage", "--bundle"].includes(mode) || !directory || extra.length)) {
    throw new Error("Usage: node npm/pack.mjs [--stage DIR | --bundle DIR]");
  }
  const { cli, targetDir } = workspace();
  if (mode === "--stage") return stageNative(cli, directory);

  const output = join(targetDir, "npm");
  await mkdir(output, { recursive: true });
  const stage = await mkdtemp(join(output, "pack-"));
  try {
    const native = join(stage, "native");
    const bundle = mode === "--bundle";
    if (bundle) await stageBundle(directory, native);
    else await stageNative(cli, native);
    console.log(await pack(stage, output, manifest(cli, bundle)));
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

await main(process.argv.slice(2));
