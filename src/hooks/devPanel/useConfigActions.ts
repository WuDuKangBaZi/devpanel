import { useCallback, type Dispatch, type MutableRefObject, type SetStateAction } from "react";
import { useWorkspace } from "../useWorkspace";
import type { Messages } from "../../i18n/zh-CN";
import type {
  ConfigPayload,
  ImportPreview,
  ImportOptions,
  LaunchBinding,
  ProjectConfig,
} from "../../types/project";
import { getErrorMessage, type ToastMessage } from "./helpers";

interface UseConfigActionsParams {
  mRef: MutableRefObject<Messages>;
  configPath: string;
  defaultShellRef: MutableRefObject<string | undefined>;
  applyConfigPayload: (payload: ConfigPayload) => void;
  cleanupClientStateForProject: (projectId: string) => void;
  setSelectedId: Dispatch<SetStateAction<string | null>>;
  setSelectedCommandByProject: Dispatch<
    SetStateAction<Record<string, string>>
  >;
  pushToast: (message: string, type?: ToastMessage["type"]) => void;
}

export function useConfigActions({
  mRef,
  configPath,
  defaultShellRef,
  applyConfigPayload,
  cleanupClientStateForProject,
  setSelectedId,
  setSelectedCommandByProject,
  pushToast,
}: UseConfigActionsParams) {
  const { invoke } = useWorkspace();
  const saveProject = useCallback(
    async (project: ProjectConfig, previousId: string | undefined, revision: number) => {
      try {
        const payload = await invoke<ConfigPayload>("save_project", {
          project,
          previousId: previousId ?? null,
          revision,
        });
        if (previousId && previousId !== project.id) {
          cleanupClientStateForProject(previousId);
        }
        applyConfigPayload(payload);
        setSelectedId(project.id);
        if (project.commands && project.commands.length > 0) {
          setSelectedCommandByProject((prev) => {
            const current = prev[project.id];
            if (current && project.commands!.some((c) => c.id === current)) {
              return prev;
            }
            return { ...prev, [project.id]: project.commands![0].id };
          });
        }
        pushToast(mRef.current.toasts.projectSaved(project.name), "success");
      } catch (err) {
        pushToast(mRef.current.toasts.saveFailed(getErrorMessage(err)));
        throw err;
      }
    },
    [
      mRef,
      applyConfigPayload,
      cleanupClientStateForProject,
      setSelectedId,
      setSelectedCommandByProject,
      pushToast,
    ]
  );

  const deleteProject = useCallback(
    async (id: string) => {
      try {
        const payload = await invoke<ConfigPayload>("delete_project", { id });
        cleanupClientStateForProject(id);
        applyConfigPayload(payload);
        pushToast(mRef.current.toasts.projectDeleted, "info");
      } catch (err) {
        pushToast(mRef.current.toasts.deleteFailed(getErrorMessage(err)));
      }
    },
    [mRef, applyConfigPayload, cleanupClientStateForProject, pushToast]
  );

  const createGroup = useCallback(
    async (name: string) => {
      try {
        const payload = await invoke<ConfigPayload>("create_group", { name });
        applyConfigPayload(payload);
        pushToast(mRef.current.toasts.groupCreated(name.trim()), "success");
      } catch (err) {
        pushToast(mRef.current.toasts.createGroupFailed(getErrorMessage(err)));
        throw err;
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const renameGroup = useCallback(
    async (oldName: string, newName: string) => {
      try {
        const payload = await invoke<ConfigPayload>("rename_group", {
          oldName,
          newName,
        });
        applyConfigPayload(payload);
        pushToast(mRef.current.toasts.groupRenamed(newName.trim()), "success");
      } catch (err) {
        pushToast(mRef.current.toasts.renameGroupFailed(getErrorMessage(err)));
        throw err;
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const deleteGroup = useCallback(
    async (name: string) => {
      try {
        const payload = await invoke<ConfigPayload>("delete_group", { name });
        applyConfigPayload(payload);
        pushToast(mRef.current.toasts.groupDeleted(name), "info");
      } catch (err) {
        pushToast(mRef.current.toasts.deleteGroupFailed(getErrorMessage(err)));
        throw err;
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const saveBinding = useCallback(
    async (binding: LaunchBinding, revision: number) => {
      try {
        const payload = await invoke<ConfigPayload>("save_binding", {
          binding,
          revision,
        });
        applyConfigPayload(payload);
        pushToast(mRef.current.toasts.bindingSaved(binding.name), "success");
      } catch (err) {
        pushToast(mRef.current.toasts.saveBindingFailed(getErrorMessage(err)));
        throw err;
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const deleteBinding = useCallback(
    async (id: string) => {
      try {
        const payload = await invoke<ConfigPayload>("delete_binding", { id });
        applyConfigPayload(payload);
        pushToast(mRef.current.toasts.bindingDeleted, "info");
      } catch (err) {
        pushToast(
          mRef.current.toasts.deleteBindingFailed(getErrorMessage(err))
        );
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const reorderProjects = useCallback(
    async (orderedIds: string[]) => {
      try {
        const payload = await invoke<ConfigPayload>("reorder_projects", {
          orderedIds,
        });
        applyConfigPayload(payload);
      } catch (err) {
        pushToast(mRef.current.toasts.reorderFailed(getErrorMessage(err)));
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const reorderGroups = useCallback(
    async (orderedNames: string[]) => {
      try {
        const payload = await invoke<ConfigPayload>("reorder_groups", {
          orderedNames,
        });
        applyConfigPayload(payload);
      } catch (err) {
        pushToast(mRef.current.toasts.reorderGroupFailed(getErrorMessage(err)));
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const reorderBindings = useCallback(
    async (orderedIds: string[]) => {
      try {
        const payload = await invoke<ConfigPayload>("reorder_bindings", {
          orderedIds,
        });
        applyConfigPayload(payload);
      } catch (err) {
        pushToast(
          mRef.current.toasts.reorderBindingFailed(getErrorMessage(err))
        );
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const exportConfigFile = useCallback(
    async (includeEnv = false) => {
      try {
        const savedPath = await invoke<string | null>("export_config_file", {
          includeEnv,
        });
        if (savedPath) {
          pushToast(mRef.current.toasts.configExported(savedPath), "success");
        }
      } catch (err) {
        pushToast(mRef.current.toasts.exportConfigFailed(getErrorMessage(err)));
      }
    },
    [mRef, pushToast]
  );

  const previewImportConfig = useCallback(async (replace: boolean): Promise<
    ImportPreview | null
  > => {
    try {
      return await invoke<ImportPreview | null>("preview_import_config_file", { replace });
    } catch (err) {
      pushToast(mRef.current.toasts.importConfigFailed(getErrorMessage(err)));
      return null;
    }
  }, [mRef, pushToast]);

  const applyImportConfig = useCallback(
    async (
      rawJson: string,
      replace: boolean,
      stripAutoStart: boolean,
      options: ImportOptions
    ): Promise<boolean> => {
      try {
        const payload = await invoke<ConfigPayload>("apply_import_config", {
          rawJson,
          replace,
          stripAutoStart,
          options,
        });
        applyConfigPayload(payload);
        pushToast(
          replace
            ? mRef.current.toasts.configImportedReplace
            : mRef.current.toasts.configImportedMerge,
          "success"
        );
        return true;
      } catch (err) {
        pushToast(mRef.current.toasts.importConfigFailed(getErrorMessage(err)));
        return false;
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const importConfigFile = useCallback(
    async (replace: boolean, stripAutoStart = true) => {
      try {
        const payload = await invoke<ConfigPayload | null>(
          "import_config_file",
          { replace, stripAutoStart }
        );
        if (payload) {
          applyConfigPayload(payload);
          pushToast(
            replace
              ? mRef.current.toasts.configImportedReplace
              : mRef.current.toasts.configImportedMerge,
            "success"
          );
        }
      } catch (err) {
        pushToast(mRef.current.toasts.importConfigFailed(getErrorMessage(err)));
      }
    },
    [mRef, applyConfigPayload, pushToast]
  );

  const exportLogFile = useCallback(
    async (defaultName: string, content: string) => {
      try {
        const savedPath = await invoke<string | null>("export_log_file", {
          defaultName,
          content,
        });
        if (savedPath) {
          pushToast(mRef.current.toasts.logExported(savedPath), "success");
        }
      } catch (err) {
        pushToast(mRef.current.toasts.exportLogFailed(getErrorMessage(err)));
      }
    },
    [mRef, pushToast]
  );

  const openDirectory = useCallback(
    async (path: string) => {
      try {
        await invoke("open_directory", { path });
      } catch (err) {
        pushToast(mRef.current.toasts.openDirFailed(getErrorMessage(err)));
      }
    },
    [mRef, pushToast]
  );

  const openInEditor = useCallback(
    async (path: string, editor?: string) => {
      try {
        await invoke("open_in_editor", { path, editor: editor ?? null });
      } catch (err) {
        pushToast(mRef.current.toasts.openEditorFailed(getErrorMessage(err)));
      }
    },
    [mRef, pushToast]
  );

  const openInExternalTerminal = useCallback(
    async (path: string, shell?: string) => {
      try {
        await invoke("open_in_external_terminal", {
          path,
          shell: shell ?? defaultShellRef.current ?? null,
        });
      } catch (err) {
        pushToast(mRef.current.toasts.openExtTermFailed(getErrorMessage(err)));
      }
    },
    [mRef, defaultShellRef, pushToast]
  );

  const openUrl = useCallback(
    async (url: string) => {
      try {
        await invoke("open_url", { url });
      } catch (err) {
        pushToast(mRef.current.toasts.openUrlFailed(getErrorMessage(err)));
      }
    },
    [mRef, pushToast]
  );

  const openConfigFolder = useCallback(async () => {
    if (!configPath) return;
    const normalized = configPath.replace(/\\/g, "/");
    const idx = normalized.lastIndexOf("/");
    const dir = idx > 0 ? configPath.slice(0, idx) : configPath;
    await openDirectory(dir);
  }, [configPath, openDirectory]);

  const openLogsFolder = useCallback(async () => {
    try {
      await invoke("open_logs_folder");
    } catch (err) {
      pushToast(mRef.current.toasts.openLogsFailed(getErrorMessage(err)));
    }
  }, [mRef, pushToast]);

  return {
    saveProject,
    deleteProject,
    createGroup,
    renameGroup,
    deleteGroup,
    saveBinding,
    deleteBinding,
    reorderProjects,
    reorderGroups,
    reorderBindings,
    exportConfigFile,
    previewImportConfig,
    applyImportConfig,
    importConfigFile,
    exportLogFile,
    openDirectory,
    openInEditor,
    openInExternalTerminal,
    openUrl,
    openConfigFolder,
    openLogsFolder,
  };
}
