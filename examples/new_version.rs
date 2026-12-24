//! What the tests install over `self_updating`: leaves a file to say that it
//! was started, and with which arguments.

fn main() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Written aside then renamed: the test never reads half of it.
    let half = exe.with_file_name("started.tmp");
    std::fs::write(&half, args.join(" "))?;
    std::fs::rename(half, exe.with_file_name("started.txt"))
}
