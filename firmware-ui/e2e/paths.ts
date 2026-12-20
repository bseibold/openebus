import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));

/** firmware-ui/ */
export const UI_DIR = path.resolve(here, "..");
/** The built web interface the simulator serves. */
export const DIST = path.join(UI_DIR, "dist");
/** The repository root. */
export const ROOT = path.resolve(UI_DIR, "..");
/** Where the cargo binaries are. */
export const BIN_DIR = process.env.OPENEBUS_BIN_DIR
  ? path.resolve(process.env.OPENEBUS_BIN_DIR)
  : path.join(ROOT, "target", "debug");
/** What the global setup made: definition file, update key, update server directory. */
export const WORK = path.join(here, ".work");
export const OEDF = path.join(WORK, "cha.oedf");
export const UPDATE_KEY_PUB = path.join(WORK, "update.pub.pem");
export const UPDATE_SERVER_DIR = path.join(WORK, "server");
