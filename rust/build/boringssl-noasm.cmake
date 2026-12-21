# BoringSSL (do wreq, que imita o TLS do Chrome) sem assembly: dispensa o NASM no Windows.
# Para algumas requisições por minuto, a diferença de velocidade não aparece.
set(OPENSSL_NO_ASM ON CACHE BOOL "" FORCE)
