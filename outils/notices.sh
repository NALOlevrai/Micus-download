#!/bin/sh
# Regenerate THIRD-PARTY-NOTICES: cargo-about (cargo install cargo-about --locked --features cli)
# for the crates, then the texts it cannot find (LAME's own license, the Inter font).
# Run after any Cargo.lock change. Usage (Git Bash): sh outils/notices.sh
set -e
R="$(cd "$(dirname "$0")/.." && pwd)"
cd "$R"
OUT=target/notices-crates.txt
mkdir -p target
cargo about generate --offline about.hbs -o "$OUT"
LAME="$(dirname "$(cargo metadata --format-version 1 --offline | node -e '
let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).packages.find(p=>p.name==="mp3lame-sys").manifest_path))')")"
LAME_COPYING="$(ls "$LAME"/lame*/COPYING | head -1)"
{
  cat "$OUT"
  printf '\n--------------------------------------------------------------------------------\nLAME: GNU Library General Public License version 2\n\n'
  cat "$LAME_COPYING"
  printf '\n--------------------------------------------------------------------------------\nInter font: SIL Open Font License 1.1\n\n'
  cat assets/fonts/OFL.txt
  printf '\n--------------------------------------------------------------------------------\nMuseScore General SoundFont (downloaded, not shipped): MIT License\n\n'
  cat assets/soundfont/MuseScore_General-LICENSE.txt
} | tr -d '\r' > THIRD-PARTY-NOTICES
echo "THIRD-PARTY-NOTICES: $(wc -l < THIRD-PARTY-NOTICES) lines"
