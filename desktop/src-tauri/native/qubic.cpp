#include "vendor/k12_and_key_utils.h"
#include <cstring>
extern "C" void qubic_public(const unsigned char* digits, unsigned char* output) {
    unsigned char subseed[32]; unsigned long long privateKey[4]; point_t point;
    KangarooTwelve(digits, 55, subseed, 32);
    KangarooTwelve(subseed, 32, reinterpret_cast<unsigned char*>(privateKey), 32);
    ecc_mul_fixed(privateKey, point); encode(point, output);
    qubic_wipe(subseed, 32); qubic_wipe(privateKey, 32); qubic_wipe(point, sizeof(point));
}
extern "C" void qubic_hash(const unsigned char* bytes, unsigned int len, unsigned char* output, unsigned int size) {
    KangarooTwelve(bytes, len, output, size);
}
extern "C" bool qubic_sign(const unsigned char* digits, const unsigned char* bytes, unsigned int len, unsigned char* signature) {
    alignas(8) unsigned char subseed[32], publicKey[32], digest[32];
    KangarooTwelve(digits, 55, subseed, 32); qubic_public(digits, publicKey);
    KangarooTwelve(bytes, len, digest, 32); sign(subseed, publicKey, digest, signature);
    bool valid = verify(publicKey, digest, signature);
    qubic_wipe(subseed, 32); qubic_wipe(digest, 32); return valid;
}
