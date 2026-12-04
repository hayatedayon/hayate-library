//! 使い終えたメモリを OS に返す。
//!
//! Linux の glibc の malloc は、解放されたメモリをすぐには OS に返さず、スレッドごとの
//! 領域 (アリーナ) に取っておく。スキャンや表紙の展開のように、一度に大きく使ってから
//! 手放す仕事の後は、使っていないのに数十〜数百 MB がアプリに残ったままになる。
//! 大きな仕事が終わったところで、ここを呼んで返す。

/// 解放済みで使っていないメモリを OS に返す。glibc 以外では何もしない
/// (ほかの malloc は自分で返すか、返し方が違う)
pub fn release_freed() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::os::raw::c_int;
        }
        // SAFETY: malloc_trim は引数の大きさだけを残して、すべてのアリーナの空きを
        // OS に返す。どのスレッドからいつ呼んでもよく、使用中のメモリには触れない
        unsafe {
            malloc_trim(0);
        }
    }
}
