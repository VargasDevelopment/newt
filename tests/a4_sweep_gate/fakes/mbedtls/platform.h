// SPDX-License-Identifier: MIT
#pragma once
#include <cstddef>

void* mbedtls_calloc(std::size_t, std::size_t);
void mbedtls_free(void*);
