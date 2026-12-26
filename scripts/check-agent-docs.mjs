#!/usr/bin/env node
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const agentsFlag = args.indexOf("--agents");
const agentsPath = agentsFlag >= 0 && args[agentsFlag + 1]
  ? resolve(args[agentsFlag + 1])
  : resolve(root, "AGENTS.md");
const errors = [];

function requireFile(relPath) {
  if (!existsSync(resolve(root, relPath))) errors.push("missing " + relPath);
}

const rawAgents = readFileSync(agentsPath, "utf8");
const agentLines = rawAgents.split(/\r?\n/);
if (agentLines.at(-1) === "") agentLines.pop();
if (agentLines.length > 21) {
  errors.push("AGENTS.md has " + agentLines.length + " lines; maximum is 21");
}

const agentsText = agentLines.join("\n");
if (!/^# .+$/m.test(agentsText)) errors.push("AGENTS.md needs one project title");
const headings = [...agentsText.matchAll(/^## (.+)$/gm)].map((match) => match[1].trim());
for (const required of ["Verify", "Docs"]) {
  if (!headings.includes(required)) errors.push("AGENTS.md missing ## " + required);
}
for (const heading of headings) {
  if (!["Verify", "Docs"].includes(heading)) {
    errors.push("AGENTS.md has unsupported section ## " + heading);
  }
}

const docsHeading = agentLines.findIndex((line) => line.trim() === "## Docs");
const docsSection = docsHeading >= 0 ? agentLines.slice(docsHeading + 1).join("\n") : "";
const links = [...docsSection.matchAll(/\[[^\]]+\]\(([^)]+)\)/g)].map((match) => match[1].trim());
if (links.length === 0) errors.push("## Docs needs at least one documentation route");
for (const link of links) {
  if (/^(?:https?:|mailto:|#)/.test(link)) continue;
  const target = link.split("#")[0];
  if (target && !existsSync(resolve(root, target))) {
    errors.push("broken documentation route " + link);
  }
}

requireFile("docs/module-map.yaml");
requireFile("docs/adr/README.md");
requireFile("docs/operations.md");
requireFile("docs/releases/README.md");

if (existsSync(resolve(root, "docs/module-map.yaml"))) {
  const map = readFileSync(resolve(root, "docs/module-map.yaml"), "utf8");
  for (const key of ["auth", "scheduled_jobs", "storage"]) {
    if (!new RegExp("^" + key + ":", "m").test(map)) {
      errors.push("docs/module-map.yaml missing top-level " + key);
    }
  }
}

if (errors.length > 0) {
  console.error("Agent documentation gate failed:");
  for (const error of errors) console.error("- " + error);
  process.exit(1);
}

console.log("Agent documentation gate passed (" + agentLines.length + "/21 lines).");

