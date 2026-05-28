import { invoke } from "@tauri-apps/api/core";
import type {
  BackupInfo,
  BackupResult,
  ConfigView,
  StatusInfo,
} from "./types";

export const api = {
  isInitialized: () => invoke<boolean>("enigma_is_initialized"),
  init: (passphrase: string) => invoke<void>("enigma_init", { passphrase }),
  backup: (path: string, passphrase: string) =>
    invoke<BackupResult>("enigma_backup", { path, passphrase }),
  restore: (backupId: string, dest: string, passphrase: string) =>
    invoke<void>("enigma_restore", { backupId, dest, passphrase }),
  list: (passphrase: string) =>
    invoke<BackupInfo[]>("enigma_list", { passphrase }),
  status: (passphrase: string) =>
    invoke<StatusInfo>("enigma_status", { passphrase }),
  getConfig: () => invoke<ConfigView>("enigma_get_config"),
};
