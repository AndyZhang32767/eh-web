#ifndef EH_WEB_BRIDGE_H
#define EH_WEB_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct EhServerHandle EhServerHandle;

EhServerHandle *eh_server_start(const char *data_dir, char **err_out);
void eh_server_stop(EhServerHandle *handle);
bool eh_server_exited(const EhServerHandle *handle);
bool eh_server_minimize_to_tray(const EhServerHandle *handle);
bool eh_server_lock_desktop(const EhServerHandle *handle);
char *eh_server_language(const EhServerHandle *handle);
char *eh_server_tray_snapshot(const EhServerHandle *handle);
bool eh_server_clear_cache(const EhServerHandle *handle, char **err_out);
size_t eh_server_revoke_all_sessions(const EhServerHandle *handle);
size_t eh_server_clear_all_shares(const EhServerHandle *handle);
char *eh_server_version(void);
void eh_string_free(char *ptr);

#ifdef __cplusplus
}
#endif

#endif /* EH_WEB_BRIDGE_H */
