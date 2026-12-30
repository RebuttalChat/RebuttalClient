import { execSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const pkg = JSON.parse(
  fs.readFileSync(path.join(__dirname, "..", "package.json"), "utf8"),
);
const baseVersion = pkg.version;

function git(cmd) {
  try {
    return execSync(cmd, { stdio: ["ignore", "pipe", "ignore"] })
      .toString()
      .trim();
  } catch {
    return "";
  }
}

const exactTag = git("git describe --tags --exact-match 2>/dev/null");
if (exactTag) {
  process.stdout.write(exactTag.replace(/^v/, ""));
  process.exit(0);
}

const sha = git("git rev-parse --short=7 HEAD") || "nogit";
const rawBranch =
  process.env.GITHUB_HEAD_REF ||
  process.env.GITHUB_REF_NAME ||
  git("git rev-parse --abbrev-ref HEAD") ||
  "local";

const safeBranch = rawBranch
  .replace(/[^a-zA-Z0-9-]+/g, "-")
  .replace(/^-+|-+$/g, "")
  .toLowerCase();

const isDirty = git("git status --porcelain").length > 0;
const suffix = isDirty ? `${sha}.dirty` : sha;

const version =
  safeBranch === "main" || safeBranch === "master"
    ? `${baseVersion}-main.${suffix}`
    : `${baseVersion}-${safeBranch}.${suffix}`;

process.stdout.write(version);

