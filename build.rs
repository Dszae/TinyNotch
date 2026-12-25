// Puts the icon, version and manifest into the exe. Writes the object file directly because the GNU toolchain has no resource compiler.
use std::{env, fs, path::Path};

fn u16s(out: &mut Vec<u8>, v: &[u16]) { v.iter().for_each(|x| out.extend(x.to_le_bytes())) }
fn u32s(out: &mut Vec<u8>, v: &[u32]) { v.iter().for_each(|x| out.extend(x.to_le_bytes())) }
fn pad(out: &mut Vec<u8>, to: usize) { while out.len() % to != 0 { out.push(0) } }

// One block of a VERSIONINFO resource: length, value length, is text, key, value, children.
fn block(key: &str, value: &[u8], text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![];
    u16s(&mut b, &[0, if text { value.len() / 2 } else { value.len() } as u16, text as u16]);
    u16s(&mut b, &key.encode_utf16().chain([0]).collect::<Vec<_>>());
    pad(&mut b, 4);
    b.extend(value);
    for c in children { pad(&mut b, 4); b.extend(c) }
    let len = (b.len() as u16).to_le_bytes();
    b[..2].copy_from_slice(&len);
    b
}

fn version_info(version: &str) -> Vec<u8> {
    let n: Vec<u32> = version.split('.').map(|x| x.parse().unwrap()).collect();
    let (hi, lo) = (n[0] << 16 | n[1], n[2] << 16);
    let mut fixed = vec![];
    u32s(&mut fixed, &[0xFEEF04BD, 0x10000, hi, lo, hi, lo, 0x3F, 0, 0x40004, 1, 0, 0, 0]);
    let strings: Vec<_> = [("FileDescription", "TinyNotch"), ("ProductName", "TinyNotch"), ("FileVersion", version), ("ProductVersion", version)].iter().map(|(k, v)| {
        let mut b = vec![];
        u16s(&mut b, &v.encode_utf16().chain([0]).collect::<Vec<_>>());
        block(k, &b, true, &[])
    }).collect();
    let mut language = vec![];
    u16s(&mut language, &[0x409, 1200]);
    block("VS_VERSION_INFO", &fixed, false, &[
        block("StringFileInfo", &[], true, &[block("040904B0", &[], true, &strings)]),
        block("VarFileInfo", &[], true, &[block("Translation", &language, false, &[])]),
    ])
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.ico");
    println!("cargo:rerun-if-changed=src/app.manifest");
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let ico = fs::read("src/icon.ico").unwrap();
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;

    // The icon file's directory, with each picture's offset swapped for its resource id.
    let mut group = ico[..6].to_vec();
    let mut icons = vec![];
    for i in 0..count {
        let e = &ico[6 + i * 16..][..16];
        let at = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().unwrap()) as usize;
        icons.push((i as u32 + 1, ico[at(12)..][..at(8)].to_vec()));
        group.extend(&e[..12]);
        u16s(&mut group, &[i as u16 + 1]);
    }
    let manifest = fs::read_to_string("src/app.manifest").unwrap().replace("$VERSION", &version);
    let types = [(3, icons), (14, vec![(1, group)]), (16, vec![(1, version_info(&version))]), (24, vec![(1, manifest.into_bytes())])];

    // Three levels of directories (type, id, language), then the data entries, then the data.
    let total: usize = types.iter().map(|t| t.1.len()).sum();
    let ids_at = 16 + 8 * types.len();
    let langs_at = ids_at + types.len() * 16 + total * 8;
    let entries_at = langs_at + total * 24;
    let (mut root, mut ids, mut langs, mut entries, mut data) = (vec![], vec![], vec![], vec![], vec![]);
    let mut relocations = vec![];
    let dir = |out: &mut Vec<u8>, n: usize| { u32s(out, &[0, 0, 0]); u16s(out, &[0, n as u16]) };
    dir(&mut root, types.len());
    let mut k = 0;
    for (kind, list) in &types {
        u32s(&mut root, &[*kind, 0x8000_0000 | (ids_at + ids.len()) as u32]);
        dir(&mut ids, list.len());
        for (id, bytes) in list {
            u32s(&mut ids, &[*id, 0x8000_0000 | (langs_at + k * 24) as u32]);
            dir(&mut langs, 1);
            u32s(&mut langs, &[0x409, (entries_at + k * 16) as u32]);
            pad(&mut data, 8);
            relocations.push((entries_at + k * 16) as u32);
            u32s(&mut entries, &[(entries_at + total * 16 + data.len()) as u32, bytes.len() as u32, 0, 0]);
            data.extend(bytes);
            k += 1;
        }
    }
    let mut section = [root, ids, langs, entries, data].concat();
    pad(&mut section, 4);

    // A COFF object with that one section and one symbol for the relocations to point at.
    let mut o = vec![];
    let relocations_at = 60 + section.len();
    u16s(&mut o, &[0x8664, 1]);
    u32s(&mut o, &[0, (relocations_at + relocations.len() * 10) as u32, 1]);
    u16s(&mut o, &[0, 0]);
    o.extend(b".rsrc\0\0\0");
    u32s(&mut o, &[0, 0, section.len() as u32, 60, relocations_at as u32, 0]);
    u16s(&mut o, &[relocations.len() as u16, 0]);
    u32s(&mut o, &[0x4030_0040]); // initialized data, 4-byte aligned, readable
    o.extend(section);
    for r in relocations { u32s(&mut o, &[r, 0]); u16s(&mut o, &[3]) } // ADDR32NB
    o.extend(b".rsrc\0\0\0");
    u32s(&mut o, &[0]);
    u16s(&mut o, &[1, 0]);
    o.extend([3, 0]);
    u32s(&mut o, &[4]);

    let file = Path::new(&env::var("OUT_DIR").unwrap()).join("resources.o");
    fs::write(&file, o).unwrap();
    println!("cargo:rustc-link-arg-bins={}", file.display());
}
