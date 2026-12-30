// The packages of this version. A release puts the site online after its packages, and an older one leaves it as it is, so
// they are those of the newest version. The job `site` in release.yml looks whether each of them is there.
import cargo from "../../Cargo.toml?raw";

const GITHUB = "https://github.com/devgyurak/killerwhale";
const found = /^\[workspace\.package\]\n(?:(?!\[).*\n)*?version = "([^"]+)"/m.exec(cargo);
if (!found) throw new Error("Cargo.toml: there is no version in [workspace.package]");

export const version = found[1];
export const releases = `${GITHUB}/releases`;
/** `end` is what the name of the file ends with, such as `macos-arm64.dmg`. */
export const download = (end: string) => `${releases}/download/v${version}/killerwhale-${version}-${end}`;
