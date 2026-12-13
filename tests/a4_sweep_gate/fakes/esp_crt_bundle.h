// SPDX-License-Identifier: MIT
#pragma once
#include <cstddef>

typedef int esp_err_t;
enum { ESP_OK = 0, ESP_FAIL = -1, ESP_ERR_NO_MEM = 0x101, ESP_ERR_INVALID_STATE = 0x103 };
esp_err_t esp_crt_bundle_attach(void* conf);

struct mbedtls_x509_crt {};
struct mbedtls_ssl_config {
    bool bundle = false;
    mbedtls_x509_crt* root = nullptr;
};
void mbedtls_x509_crt_init(mbedtls_x509_crt*);
void mbedtls_x509_crt_free(mbedtls_x509_crt*);
int mbedtls_x509_crt_parse_der_nocopy(mbedtls_x509_crt*, const unsigned char*, std::size_t);
void mbedtls_ssl_conf_ca_chain(mbedtls_ssl_config*, mbedtls_x509_crt*, void*);
