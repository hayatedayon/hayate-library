//! ヘッダーのライブラリの切り替え。

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::super::{Controller, Library, LibraryEntry};

/// ライブラリの短い名前 (切り替えの欄に出す)。場所の最後のフォルダの名前で、同じ名前が
/// 2 つ以上あれば、見分けがつくまで上のフォルダの名前を前に足す ("NAS/Books" と "home/Books")。
/// 区切りは `/` と `\\` (Windows と、`smb://` などの共有)
pub fn library_short_names(paths: &[&str]) -> Vec<String> {
    let parts: Vec<Vec<&str>> = paths
        .iter()
        .map(|path| {
            path.split(['/', '\\'])
                .filter(|part| !part.is_empty())
                .collect()
        })
        .collect();
    let name = |parts: &[&str], depth: usize| -> String {
        if parts.is_empty() {
            return String::from("/");
        }
        parts[parts.len().saturating_sub(depth)..].join("/")
    };
    let mut depths = vec![1usize; paths.len()];
    // 同じ名前が残るあいだ、その名前のものだけ 1 段ずつ深くする (深さはフォルダの数まで)
    loop {
        let names: Vec<String> = parts
            .iter()
            .zip(&depths)
            .map(|(p, &d)| name(p, d))
            .collect();
        let mut changed = false;
        for i in 0..names.len() {
            let clash = names
                .iter()
                .enumerate()
                .any(|(j, other)| j != i && *other == names[i]);
            if clash && depths[i] < parts[i].len() {
                depths[i] += 1;
                changed = true;
            }
        }
        if !changed {
            return names;
        }
    }
}

impl Controller {
    pub(super) fn library_selected(self: &Rc<Self>, index: i32) {
        let id = {
            let settings = self.settings.borrow();
            usize::try_from(index)
                .ok()
                .and_then(|i| settings.libraries.get(i))
                .filter(|library| !library.current)
                .map(|library| library.id.to_string())
        };
        if let Some(id) = id {
            self.switch_library(id);
        }
    }

    /// 登録したライブラリを画面に映す。切り替えの欄には名前 (付けていなければフォルダの
    /// 名前) を、開いた一覧にはその下に場所を出す
    pub(in crate::ui) fn show_libraries(&self, libraries: &[LibraryEntry]) {
        let library = self.window.global::<Library>();
        let names: Vec<SharedString> = libraries
            .iter()
            .map(|l| {
                if l.name.is_empty() {
                    l.default_name.clone()
                } else {
                    l.name.clone()
                }
            })
            .collect();
        let places: Vec<SharedString> = libraries.iter().map(|l| l.path.clone()).collect();
        let missing: Vec<bool> = libraries.iter().map(|l| !l.exists).collect();
        library.set_library_names(ModelRc::new(VecModel::from(names)));
        library.set_library_paths(ModelRc::new(VecModel::from(places)));
        library.set_library_missing(ModelRc::new(VecModel::from(missing)));
        library.set_library_index(libraries.iter().position(|l| l.current).unwrap_or(0) as i32);
        library.set_libraries(ModelRc::new(VecModel::from(libraries.to_vec())));
    }
}

#[cfg(test)]
mod library_name_tests {
    use super::library_short_names;

    #[test]
    fn names_a_library_after_its_folder_and_tells_same_names_apart() {
        assert_eq!(
            library_short_names(&["/home/a/Books", "/mnt/nas/Comics/"]),
            vec!["Books", "Comics"]
        );
        assert_eq!(
            library_short_names(&[
                "/home/a/Books",
                "smb://nas/share/Books",
                "C:\\Users\\a\\Manga"
            ]),
            vec!["a/Books", "share/Books", "Manga"]
        );
        assert_eq!(library_short_names(&["/"]), vec!["/"]);
    }
}
