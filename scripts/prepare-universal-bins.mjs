import { execFileSync } from "node:child_process";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const target = process.env.TAURI_ENV_TARGET_TRIPLE;
if (process.platform !== "darwin" || target !== "universal-apple-darwin") {
  process.exit(0);
}

const cargoDir = fileURLToPath(new URL("../src-tauri/", import.meta.url));
const metadata = execFileSync("cargo", ["metadata", "--format-version=1", "--no-deps", "--locked"], {
  cwd: cargoDir,
  encoding: "utf8",
});
const { target_directory: targetDir } = JSON.parse(metadata);
const profile = process.env.TAURI_ENV_DEBUG === "true" ? "debug" : "release";
const outputDir = join(targetDir, target, profile);
mkdirSync(outputDir, { recursive: true });

const identity = process.env.APPLE_SIGNING_IDENTITY || "-";
const timestamp = identity === "-" ? "--timestamp=none" : "--timestamp";

// Tauri builds all Cargo bins but only merges the main one. Its bundler
// signs the main executable before either helper, so both must be pre-signed.
for (const name of ["nexterm-mcp", "nexterm-remote-bridge"]) {
  const arm64 = join(targetDir, "aarch64-apple-darwin", profile, name);
  const x64 = join(targetDir, "x86_64-apple-darwin", profile, name);
  const output = join(outputDir, name);
  console.log(`Preparing universal ${name}`);
  execFileSync("lipo", ["-create", arm64, x64, "-output", output], { stdio: "inherit" });
  execFileSync("codesign", ["--force", "--options", "runtime", timestamp, "--sign", identity, output], {
    stdio: "inherit",
  });
}
