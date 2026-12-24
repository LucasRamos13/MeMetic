//! Native file dialogs (xdg-desktop-portal) on a background thread.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogPurpose {
    OpenGame,
    OpenTable,
    SaveTable,
    AddScript,
}

pub struct PendingDialog {
    pub purpose: DialogPurpose,
    pub rx: Receiver<Option<PathBuf>>,
}

pub fn open(purpose: DialogPurpose) -> PendingDialog {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let d = rfd::FileDialog::new().set_directory(&home);
        let r = match purpose {
            DialogPurpose::OpenGame => d.set_title("Abrir jogo pelo MeMetic").pick_file(),
            DialogPurpose::OpenTable => d
                .set_title("Abrir tabela")
                .add_filter("Tabelas (.mmt, .CT)", &["mmt", "CT", "ct"])
                .pick_file(),
            DialogPurpose::SaveTable => d.set_title("Salvar tabela").add_filter("Tabela MeMetic", &["mmt"]).set_file_name("cheats.mmt").save_file(),
            DialogPurpose::AddScript => d
                .set_title("Adicionar script Auto Assembler")
                .add_filter("Auto Assembler", &["cea", "txt", "asm"])
                .pick_file(),
        };
        let _ = tx.send(r);
    });
    PendingDialog { purpose, rx }
}
