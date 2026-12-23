// Read package metadata and executable paths from Cargo, including custom target directories.
import { execFileSync } from "node:child_process";

function cargo(...args) {
  return execFileSync("cargo", args, {
    cwd: new URL("../", import.meta.url),
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
    maxBuffer: 16 * 1024 * 1024,
  });
}

export function workspace() {
  const metadata = JSON.parse(cargo("metadata", "--locked", "--no-deps", "--format-version=1"));
  const cli = metadata.packages.find(pkg => pkg.name === "astro-diagnostics-cli");
  if (!cli) throw new Error("Missing astro-diagnostics-cli in Cargo workspace");
  return { cli, targetDir: metadata.target_directory };
}

export function build(cli, binary, target) {
  const messages = cargo(
    "build", "--locked", "--release", "--target", target,
    "-p", cli.name, "--bin", binary, "--message-format=json-render-diagnostics",
  );
  for (const line of messages.trim().split("\n")) {
    const { package_id, executable } = JSON.parse(line);
    if (package_id === cli.id && executable) {
      execFileSync(executable, ["--version"], { stdio: "ignore" });
      return executable;
    }
  }
  throw new Error(`Cargo did not produce an executable for ${cli.name}`);
}
