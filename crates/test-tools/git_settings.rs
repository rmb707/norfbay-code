//! Tests use none of the Git settings of whoever runs them, such as a hooks folder or a key to sign with.
//! `mod` with this file is all that a test program needs.

extern "C" fn forget_them() {
    // SAFETY: this runs before `main`, so nothing else reads or writes the environment yet.
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" });
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::remove_var("GIT_CONFIG_COUNT");
    }
}

/// What is in this section of a program is called as it starts.
#[used]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
#[cfg_attr(not(any(target_os = "macos", windows)), unsafe(link_section = ".init_array"))]
static AT_THE_START: extern "C" fn() = forget_them;
