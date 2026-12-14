fn main() {
    println!("cargo::rustc-check-cfg=cfg(mnemosyne_loom)");
    println!("cargo::rustc-cfg=mnemosyne_loom");
}
