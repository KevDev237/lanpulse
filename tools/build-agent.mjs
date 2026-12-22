// FR — Compile l'agent système pour la cible de Tauri et le place dans src-tauri/binaries, où
//      Tauri l'embarque. Pour Windows, ajoute le pilote officiel WinDivert, vérifié par empreinte.
// EN — Builds the system agent for the Tauri target and puts it in src-tauri/binaries, where
//      Tauri bundles it. For Windows, adds the official WinDivert driver, verified by checksum.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const TAURI_DIR = join(ROOT, "src-tauri");
const BINARIES = join(TAURI_DIR, "binaries");
const WINDIVERT_VERSION = "2.2.2";
const WINDIVERT_URL = `https://github.com/basil00/WinDivert/releases/download/v${WINDIVERT_VERSION}/WinDivert-${WINDIVERT_VERSION}-A.zip`;
const WINDIVERT_SHA256 = "63cb41763bb4b20f600b6de04e991a9c2be73279e317d4d82f237b150c5f3f15";

/**
 * FR — Triplet de la machine, utilisé quand Tauri n'en impose pas.
 * EN — Triple of this machine, used when Tauri does not impose one.
 */
function hostTriple() {
  const output = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  return output.match(/^host: (.+)$/m)[1];
}

/**
 * FR — Télécharge WinDivert et refuse toute archive dont l'empreinte diffère.
 * EN — Downloads WinDivert and rejects any archive with a different checksum.
 */
async function fetchWinDivert() {
  const destination = join(BINARIES, "windivert");
  if (existsSync(join(destination, "WinDivert64.sys"))) return;
  const response = await fetch(WINDIVERT_URL);
  if (!response.ok) throw new Error(`WinDivert : téléchargement refusé (${response.status})`);
  const archive = Buffer.from(await response.arrayBuffer());
  const checksum = createHash("sha256").update(archive).digest("hex");
  if (checksum !== WINDIVERT_SHA256) throw new Error(`WinDivert : empreinte inattendue ${checksum}`);

  const workspace = mkdtempSync(join(tmpdir(), "lanpulse-windivert-"));
  const archivePath = join(workspace, "windivert.zip");
  writeFileSync(archivePath, archive);
  execFileSync("tar", ["-xf", archivePath, "-C", workspace]);
  const extracted = join(workspace, `WinDivert-${WINDIVERT_VERSION}-A`);
  mkdirSync(destination, { recursive: true });
  copyFileSync(join(extracted, "x64", "WinDivert.dll"), join(destination, "WinDivert.dll"));
  copyFileSync(join(extracted, "x64", "WinDivert64.sys"), join(destination, "WinDivert64.sys"));
  copyFileSync(join(extracted, "LICENSE"), join(destination, "WinDivert-LICENSE.txt"));
  rmSync(workspace, { recursive: true, force: true });
}

const target = process.env.TAURI_ENV_TARGET_TRIPLE || hostTriple();
const isWindows = target.includes("windows");
const extension = isWindows ? ".exe" : "";

mkdirSync(BINARIES, { recursive: true });
execFileSync(
  "cargo",
  ["build", "--release", "--package", "lanpulse-agent", "--target", target, "--manifest-path", join(TAURI_DIR, "Cargo.toml")],
  { stdio: "inherit" },
);
copyFileSync(
  join(TAURI_DIR, "target", target, "release", `lanpulse-agent${extension}`),
  join(BINARIES, `lanpulse-agent-${target}${extension}`),
);
if (isWindows) await fetchWinDivert();
