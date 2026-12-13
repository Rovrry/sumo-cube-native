//! Dynamic OpenGL / GLES 3.0 procedure loader via system `libepoxy.so.0`.

use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;

use sumo_gl::glow;

type GetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *const c_void;
type GetCurrentContextFn = unsafe extern "C" fn() -> *const c_void;
type GlGetStringFn = unsafe extern "C" fn(u32) -> *const u8;

static EPOXY_LIB: OnceLock<Result<libloading::Library, String>> = OnceLock::new();

fn epoxy_library() -> Result<&'static libloading::Library, String> {
    let entry = EPOXY_LIB.get_or_init(|| {
        // SAFETY: Loading the standard system GL dispatch shared library (`libepoxy.so.0`) once
        // for the process lifetime.
        unsafe { libloading::Library::new("libepoxy.so.0") }
            .map_err(|err| format!("failed to load libepoxy.so.0: {err}"))
    });
    match entry {
        Ok(lib) => Ok(lib),
        Err(err) => Err(err.clone()),
    }
}

/// Reads an exported function-pointer global variable from `libepoxy.so.0` (e.g. `epoxy_eglGetProcAddress`).
///
/// Note: In `libepoxy`, API entries like `epoxy_eglGetProcAddress` and `epoxy_gl*` are exported
/// data symbols (`*mut fn_ptr`), not text functions directly, so `dlsym` returns the address of
/// the pointer variable which must be dereferenced once.
unsafe fn read_epoxy_fn_ptr<T: Copy>(lib: &libloading::Library, symbol_bytes: &[u8]) -> Option<T> {
    if std::mem::size_of::<T>() != std::mem::size_of::<*const c_void>() {
        return None;
    }
    let sym: libloading::Symbol<'_, *const *const c_void> = unsafe { lib.get(symbol_bytes).ok()? };
    let slot_ptr: *const *const c_void = *sym;
    if slot_ptr.is_null() {
        return None;
    }
    let target_ptr: *const c_void = unsafe { *slot_ptr };
    if target_ptr.is_null() {
        return None;
    }
    Some(unsafe { std::mem::transmute_copy::<*const c_void, T>(&target_ptr) })
}

fn has_active_egl_context(lib: &libloading::Library) -> bool {
    // SAFETY: `epoxy_eglGetCurrentContext` is an exported pointer to `EGLContext (*)(void)`.
    let Some(get_ctx) =
        (unsafe { read_epoxy_fn_ptr::<GetCurrentContextFn>(lib, b"epoxy_eglGetCurrentContext\0") })
    else {
        return false;
    };
    // SAFETY: Calling `eglGetCurrentContext()` returns NULL if no EGL context is current.
    !unsafe { get_ctx() }.is_null()
}

fn has_active_glx_context(lib: &libloading::Library) -> bool {
    // SAFETY: `epoxy_glXGetCurrentContext` is an exported pointer to `GLXContext (*)(void)`.
    let Some(get_ctx) =
        (unsafe { read_epoxy_fn_ptr::<GetCurrentContextFn>(lib, b"epoxy_glXGetCurrentContext\0") })
    else {
        return false;
    };
    // SAFETY: Calling `glXGetCurrentContext()` returns NULL if no GLX context is current.
    !unsafe { get_ctx() }.is_null()
}

fn resolve_via_epoxy_symbol(lib: &libloading::Library, name: &CStr) -> *const c_void {
    let Ok(name_str) = name.to_str() else {
        return std::ptr::null();
    };
    let mut sym_name = Vec::with_capacity("epoxy_".len() + name_str.len() + 1);
    sym_name.extend_from_slice(b"epoxy_");
    sym_name.extend_from_slice(name_str.as_bytes());
    sym_name.push(0);

    // SAFETY: Reading the exported `epoxy_<glFunc>` dispatch pointer variable from `libepoxy.so.0`.
    unsafe { read_epoxy_fn_ptr::<*const c_void>(lib, &sym_name) }.unwrap_or(std::ptr::null())
}

/// Resolves OpenGL / GLES 3.0 functions from the active context (`Wayland` EGL or `X11` GLX)
/// via `libepoxy.so.0`.
///
/// Must be called while a valid GL context is current on the calling thread (e.g., inside
/// `GtkGLArea::realize` after `make_current()`).
pub fn create_glow_context() -> Result<glow::Context, String> {
    let lib = epoxy_library()?;

    let proc_loader: GetProcAddressFn = if has_active_egl_context(lib) {
        // SAFETY: Reading `epoxy_eglGetProcAddress` pointer variable from `libepoxy.so.0`.
        unsafe { read_epoxy_fn_ptr::<GetProcAddressFn>(lib, b"epoxy_eglGetProcAddress\0") }
            .ok_or_else(|| "failed to resolve epoxy_eglGetProcAddress".to_string())?
    } else if has_active_glx_context(lib) {
        // SAFETY: Reading `epoxy_glXGetProcAddress` or `ARB` pointer variable from `libepoxy.so.0`.
        unsafe {
            read_epoxy_fn_ptr::<GetProcAddressFn>(lib, b"epoxy_glXGetProcAddress\0").or_else(|| {
                read_epoxy_fn_ptr::<GetProcAddressFn>(lib, b"epoxy_glXGetProcAddressARB\0")
            })
        }
        .ok_or_else(|| "failed to resolve epoxy_glXGetProcAddress".to_string())?
    } else {
        return Err(
            "no active OpenGL / GLES context (neither EGL nor GLX current context found)"
                .to_string(),
        );
    };

    let resolve_fn = |name: &CStr| -> *const c_void {
        // SAFETY: `proc_loader` takes a NUL-terminated ASCII GL procedure name.
        let ptr = unsafe { proc_loader(name.as_ptr()) };
        if !ptr.is_null() {
            return ptr;
        }
        resolve_via_epoxy_symbol(lib, name)
    };

    // Guard before `glow::Context::from_loader_function_cstr` so an uninitialized context returns
    // an `Err` instead of panicking inside `glow`.
    let gl_get_string_ptr = resolve_fn(c"glGetString");
    if gl_get_string_ptr.is_null() {
        return Err("failed to resolve glGetString from active GL context".to_string());
    }
    // SAFETY: `glGetString` has signature `extern "C" fn(GLenum) -> *const GLubyte`.
    let gl_get_string =
        unsafe { std::mem::transmute::<*const c_void, GlGetStringFn>(gl_get_string_ptr) };
    // SAFETY: Probing active context's `GL_VERSION`.
    let version_ptr = unsafe { gl_get_string(glow::VERSION) };
    if version_ptr.is_null() {
        return Err(
            "no active OpenGL / GLES context (glGetString(GL_VERSION) returned null)".to_string(),
        );
    }

    // SAFETY: Valid current GL context verified above and `EPOXY_LIB` remains resident in `OnceLock`.
    let gl = unsafe { glow::Context::from_loader_function_cstr(resolve_fn) };
    Ok(gl)
}
