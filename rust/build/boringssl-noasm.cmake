# BoringSSL (do wreq, que imita o TLS do Chrome) sem assembly: dispensa o NASM no Windows.
# Para algumas requisições por minuto, a diferença de velocidade não aparece.
set(OPENSSL_NO_ASM ON CACHE BOOL "" FORCE)

# Runtime do C estático (/MT), como o resto do Ventude (+crt-static em .cargo/config.toml).
# Com um toolchain próprio o btls-sys não escolhe o runtime sozinho, então fica aqui.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded" CACHE STRING "" FORCE)
