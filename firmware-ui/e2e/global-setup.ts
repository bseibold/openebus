// Makes what the tests upload or serve, with the real tools of the workspace: the definition file of wolf/cha
// (`openebus definitions build`) and a signed firmware update for the simulator (a synthetic image of
// `sim-image`, signed and published by `openebus image`), with a throwaway key the simulator is told to trust.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { BIN_DIR, DIST, ROOT, UPDATE_SERVER_DIR, WORK } from "./paths";

function tool(name: string): string {
  const file = path.join(BIN_DIR, name);
  if (!fs.existsSync(file)) throw new Error(`${file} is missing: run cargo build -p openebus-sim -p openebus-cli`);
  return file;
}

function run(file: string, args: string[]) {
  try {
    execFileSync(file, args, { stdio: "pipe", cwd: ROOT });
  } catch (e) {
    const err = e as { stderr?: Buffer };
    throw new Error(`${file} ${args.join(" ")} failed:\n${err.stderr?.toString() ?? e}`);
  }
}

export default function globalSetup() {
  if (!fs.existsSync(path.join(DIST, "index.html"))) throw new Error(`${DIST} is missing: run npm run build`);
  const openebus = tool("openebus");
  const simImage = tool("sim-image");
  tool("openebus-sim");

  fs.rmSync(WORK, { recursive: true, force: true });
  fs.mkdirSync(WORK, { recursive: true });

  run(openebus, [
    "definitions",
    "build",
    "--definitions",
    path.join(ROOT, "testdata", "definitions"),
    "--out-dir",
    path.join(WORK, "defs"),
    "wolf/cha",
  ]);
  fs.copyFileSync(path.join(WORK, "defs", "wolf", "cha.oedf"), path.join(WORK, "cha.oedf"));

  run(openebus, ["image", "keygen", "--dir", WORK, "update"]);
  const plain = path.join(WORK, "update-unsigned.bin");
  const signed = path.join(WORK, "update-signed.bin");
  run(simImage, ["--out", plain]);
  run(openebus, ["image", "sign", "--key", path.join(WORK, "update.pem"), plain, "-o", signed]);
  run(openebus, ["image", "publish", "--server-dir", UPDATE_SERVER_DIR, signed]);
}
