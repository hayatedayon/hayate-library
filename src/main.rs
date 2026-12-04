// リリースで Windows に余計なコンソールのウィンドウを出さない。消さないこと
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    hayate_library_lib::run();
}
