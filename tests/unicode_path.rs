//! Paths are UTF-8. On Windows plain `fopen` reads them in the ANSI code page,
//! so a file in `Téléchargements` could be neither read nor written.

use libembroidery_sys::*;
use std::ffi::CString;

#[test]
fn files_with_non_ascii_paths_are_written_and_read() {
    let empty = CString::new("").unwrap();
    // Accents exist in Windows-1252; the Japanese folder is in no Western code page.
    for name in ["Téléchargements été", "刺繍"] {
        let dir = std::env::temp_dir().join(format!("libemb_{}_{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // `.col` opens its file by a different route from the stitch formats.
        for file in ["pissenlit_é.exp", "pissenlit_é.dst", "pissenlit_é.pes", "pissenlit_é.col"] {
            let path = dir.join(file);
            let c = CString::new(path.to_str().unwrap()).unwrap();
            unsafe {
                let p = embPattern_create();
                embPattern_addThread(p, EmbThread {
                    color: EmbColor { r: 10, g: 20, b: 30 },
                    description: empty.as_ptr(),
                    catalogNumber: empty.as_ptr(),
                });
                for i in 0..10 {
                    embPattern_addStitchAbs(p, i as f64, (i % 2) as f64, NORMAL as _, 1);
                }
                assert_eq!(embPattern_write(p, c.as_ptr()), 1, "write {}", path.display());
                embPattern_free(p);
                assert!(path.exists(), "written under another name: {}", path.display());

                let p = embPattern_create();
                assert_eq!(embPattern_read(p, c.as_ptr()), 1, "read {}", path.display());
                embPattern_free(p);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
