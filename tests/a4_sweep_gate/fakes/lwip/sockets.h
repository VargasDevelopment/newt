// SPDX-License-Identifier: MIT
#pragma once
#define LWIP_SOCKET_OFFSET 54
#define CONFIG_LWIP_MAX_SOCKETS 16
#define SHUT_RDWR 2
int lwip_shutdown(int s, int how);
