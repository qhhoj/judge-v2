//! What a zip's entry is called. `init.yml` names files the way the backend's reader (yauzl) decodes them, by the
//! name's UTF-8 flag; the `zip` crate ignores the flag and guesses from the bytes.

use std::sync::LazyLock;
use zip::read::ZipFileEntry;

const UTF8_FLAG: u16 = 1 << 11;

/// Code page 437 from 0x80, the encoding of a name without the UTF-8 flag.
static CP437_HIGH: LazyLock<Vec<char>> = LazyLock::new(|| {
    let high = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
                └┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    high.chars().collect()
});

fn from_cp437(byte: u8) -> char {
    byte.checked_sub(0x80).map_or(char::from(byte), |high| CP437_HIGH[usize::from(high)])
}

/// The name in the entry's Unicode Path field when that is valid, else the one in its header.
pub fn entry_name(entry: &ZipFileEntry<'_>) -> String {
    let name = entry.name_raw();
    if entry.flags().as_u16() & UTF8_FLAG != 0 {
        return String::from_utf8_lossy(name).into_owned();
    }
    name.iter().map(|&byte| from_cp437(byte)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::{FileOptionExtension, FileOptions, FullFileOptions, SimpleFileOptions};

    const UNICODE_PATH: u16 = 0x7075;
    const CRC_OF_OLD_OUT: u32 = 0xf550_9158;

    fn zip_of<T: FileOptionExtension>(name: &str, options: FileOptions<'_, '_, T>) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file(name, options).unwrap();
        writer.finish().unwrap().into_inner()
    }

    /// A zip whose one entry has these bytes as its name and no UTF-8 flag.
    fn zip_of_bytes(name: &[u8]) -> Vec<u8> {
        let stand_in = "x".repeat(name.len());
        let mut zip = zip_of(&stand_in, SimpleFileOptions::default());
        while let Some(at) = zip.windows(name.len()).position(|bytes| bytes == stand_in.as_bytes()) {
            zip[at..at + name.len()].copy_from_slice(name);
        }
        zip
    }

    /// `old.out` with a Unicode Path field that calls it `new.out`.
    fn renamed(crc: u32) -> Vec<u8> {
        let field = [&[1][..], &crc.to_le_bytes(), b"new.out"].concat();
        let mut options = FullFileOptions::default();
        options.add_extra_field(UNICODE_PATH, field.into_boxed_slice(), true).unwrap();
        zip_of("old.out", options)
    }

    fn name_in(zip: &[u8]) -> String {
        let archive = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
        entry_name(&archive.by_index_data(0).unwrap())
    }

    #[test]
    fn a_name_without_the_utf8_flag_is_code_page_437_also_when_it_reads_as_utf8() {
        assert_eq!(name_in(&zip_of("bài.out", SimpleFileOptions::default())), "bài.out");
        assert_eq!(name_in(&zip_of_bytes("bài.out".as_bytes())), "b├ái.out");
        assert_eq!(name_in(&zip_of_bytes(&[b'b', 0x80, 0x85, 0xff])), "bÇà\u{a0}");
    }

    #[test]
    fn a_unicode_path_counts_only_with_the_crc_of_the_name_it_replaces() {
        assert_eq!(name_in(&renamed(CRC_OF_OLD_OUT)), "new.out");
        assert_eq!(name_in(&renamed(CRC_OF_OLD_OUT + 1)), "old.out");
    }
}
