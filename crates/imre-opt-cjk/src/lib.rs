//! Packed character maps for the stateless Shift JIS, Big5 and EUC-JP codecs.
//!
//! An optional runtime part: on WebAssembly the runtime reaches `IMRE_OPT_CJK`
//! through a weak reference, so these tables (about 150 KB) are linked only
//! when the compiler forces the symbol for a program that names one of the
//! codecs. Native builds reference it directly.

/// One 256-entry page of the inverse (encode) map: `[lead, trail]` per low byte.
pub type Page = [[u8; 2]; 256];

pub const UNMAPPED: u16 = 0xfffe;

/// The three packed tables and their inverses.
pub struct Tables {
    /// Shift JIS / JIS X 0208, 42 rows of 188 columns, little-endian scalars.
    pub shift_jis: &'static [u8],
    /// JIS X 0212 (EUC-JP's three-byte plane), 77 rows of 94 columns.
    pub jis_x_0212: &'static [u8],
    /// Big5, 89 rows of 157 columns.
    pub big5: &'static [u8],
    pub shift_jis_index: &'static [u8; 256],
    pub shift_jis_encode: &'static [Page],
    pub jis_x_0212_index: &'static [u8; 256],
    pub jis_x_0212_encode: &'static [Page],
    pub big5_index: &'static [u8; 256],
    pub big5_encode: &'static [Page],
}

// Rows and columns omit byte-range gaps. The packed tables are reproducible
// with scripts/generate-shift-jis.py on the pinned CPython.
const SHIFT_JIS: &[u8; 42 * 188 * 2] = include_bytes!("shift_jis.bin");
const JIS_X_0212: &[u8; 77 * 94 * 2] = include_bytes!("jis_x_0212.bin");
const BIG5: &[u8; 89 * 157 * 2] = include_bytes!("big5.bin");

#[derive(Clone, Copy)]
enum Format {
    ShiftJis,
    Big5,
    EucJp,
}

impl Format {
    const fn table(self) -> &'static [u8] {
        match self {
            Self::ShiftJis => SHIFT_JIS,
            Self::Big5 => BIG5,
            Self::EucJp => JIS_X_0212,
        }
    }

    const fn columns(self) -> usize {
        match self {
            Self::ShiftJis => 188,
            Self::Big5 => 157,
            Self::EucJp => 94,
        }
    }
}

const fn page_index(table: &[u8]) -> ([u8; 256], usize) {
    let mut pages = [u8::MAX; 256];
    let mut count = 0;
    let mut i = 0;
    while i < table.len() {
        let scalar = u16::from_le_bytes([table[i], table[i + 1]]);
        let page = table[i + 1] as usize;
        if scalar != UNMAPPED && pages[page] == u8::MAX {
            pages[page] = count as u8;
            count += 1;
        }
        i += 2;
    }
    (pages, count)
}

const SHIFT_JIS_PAGES: ([u8; 256], usize) = page_index(SHIFT_JIS);
const JIS_X_0212_PAGES: ([u8; 256], usize) = page_index(JIS_X_0212);
const BIG5_PAGES: ([u8; 256], usize) = page_index(BIG5);

const fn invert<const N: usize>(format: Format, index: &[u8; 256]) -> [Page; N] {
    let table = format.table();
    let mut pages = [[[0; 2]; 256]; N];
    let mut i = 0;
    while i < table.len() / 2 {
        let low = table[2 * i];
        let high = table[2 * i + 1];
        if u16::from_le_bytes([low, high]) != UNMAPPED {
            let row = (i / format.columns()) as u8;
            let col = (i % format.columns()) as u8;
            let lead = match format {
                Format::ShiftJis if row < 31 => 0x81 + row,
                Format::ShiftJis => 0xc1 + row,
                Format::Big5 | Format::EucJp => 0xa1 + row,
            };
            let trail = match format {
                Format::EucJp => 0xa1 + col,
                _ if col < 63 => 0x40 + col,
                Format::ShiftJis => 0x41 + col,
                Format::Big5 => 0xa1 + (col - 63),
            };
            // Later pairs are canonical for the four duplicate Big5 mappings.
            pages[index[high as usize] as usize][low as usize] = [lead, trail];
        }
        i += 1;
    }
    pages
}

static SHIFT_JIS_INDEX: [u8; 256] = SHIFT_JIS_PAGES.0;
static JIS_X_0212_INDEX: [u8; 256] = JIS_X_0212_PAGES.0;
static BIG5_INDEX: [u8; 256] = BIG5_PAGES.0;
static SHIFT_JIS_ENCODE: [Page; SHIFT_JIS_PAGES.1] = invert(Format::ShiftJis, &SHIFT_JIS_PAGES.0);
static JIS_X_0212_ENCODE: [Page; JIS_X_0212_PAGES.1] = invert(Format::EucJp, &JIS_X_0212_PAGES.0);
static BIG5_ENCODE: [Page; BIG5_PAGES.1] = invert(Format::Big5, &BIG5_PAGES.0);

/// The symbol the runtime references (weakly on WebAssembly).
#[unsafe(no_mangle)]
pub static IMRE_OPT_CJK: Tables = Tables {
    shift_jis: SHIFT_JIS,
    jis_x_0212: JIS_X_0212,
    big5: BIG5,
    shift_jis_index: &SHIFT_JIS_INDEX,
    shift_jis_encode: &SHIFT_JIS_ENCODE,
    jis_x_0212_index: &JIS_X_0212_INDEX,
    jis_x_0212_encode: &JIS_X_0212_ENCODE,
    big5_index: &BIG5_INDEX,
    big5_encode: &BIG5_ENCODE,
};
