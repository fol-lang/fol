/// The C library routines the archive may import.
pub const IMPORTS: [&str; 12] = [
    "dlerror",
    "dlopen",
    "dlsym",
    "pthread_attr_destroy",
    "pthread_attr_init",
    "pthread_attr_setstacksize",
    "pthread_create",
    "pthread_detach",
    "pthread_getspecific",
    "pthread_join",
    "pthread_key_create",
    "pthread_setspecific",
];
