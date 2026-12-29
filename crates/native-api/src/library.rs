// Resolve only the installed ABI when its resource starts. Keep driver modules loaded across restarts.
#[macro_export]
macro_rules! native_api {
    ($soname:literal, $($symbol:ident: fn($($arg:ty),*) $(-> $ret:ty)?),+ $(,)?) => {
        #[allow(non_snake_case)]
        struct Api {
            $($symbol: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)+
            _library: libloading::Library,
        }
        impl Api {
            fn get() ->  $crate::Result<&'static Api> {
                static API: std::sync::OnceLock<std::result::Result<Api, std::sync::Arc<libloading::Error>>> = std::sync::OnceLock::new();
                API.get_or_init(|| Self::load().map_err(std::sync::Arc::new))
                    .as_ref().map_err(|e| $crate::Error::from(e.clone()))
            }
            fn load() -> std::result::Result<Api, libloading::Error> {
                // Signatures below follow the named library's C ABI. Symbols live as long as Api.
                unsafe {
                    let library = libloading::Library::new($soname)?;
                    Ok(Api {
                        $($symbol: *library.get(stringify!($symbol).as_bytes())?,)+
                        _library: library,
                    })
                }
            }
        }
    };
}
