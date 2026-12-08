import { useCallback, useEffect, useState } from 'react';
import { fetchModels, loadModel } from '../api/client';
import type { ConfiguredModelInfo, ModelsResponse } from '../types';

const MODEL_PREF_KEY = 'maos:composer:model-id';
const THINK_PREF_KEY = 'maos:composer:enable-thinking';
const PREF_EVENT = 'maos:composer-model-pref';

function readStoredModel(): string | null {
  try {
    const raw = window.localStorage.getItem(MODEL_PREF_KEY);
    return raw && raw.trim() ? raw.trim() : null;
  } catch {
    return null;
  }
}

function readStoredThinking(): boolean {
  try {
    return window.localStorage.getItem(THINK_PREF_KEY) === '1';
  } catch {
    return false;
  }
}

function writePrefs(modelId: string | null, thinking: boolean): void {
  try {
    if (modelId) {
      window.localStorage.setItem(MODEL_PREF_KEY, modelId);
    } else {
      window.localStorage.removeItem(MODEL_PREF_KEY);
    }
    window.localStorage.setItem(THINK_PREF_KEY, thinking ? '1' : '0');
  } catch {
    // storage optional
  }
  window.dispatchEvent(new CustomEvent(PREF_EVENT, { detail: { modelId, thinking } }));
}

export function useModelSelector(externalModelsData?: ModelsResponse | null) {
  const [internalModels, setInternalModels] = useState<ModelsResponse | null>(null);
  const [selectedModelId, setSelectedModelId] = useState<string | null>(() => readStoredModel());
  const [enableThinking, setEnableThinking] = useState<boolean>(() => readStoredThinking());
  const [loadingModelId, setLoadingModelId] = useState<string | null>(null);
  const [modelError, setModelError] = useState<string | null>(null);

  const modelsResp = externalModelsData ?? internalModels;
  const models: ConfiguredModelInfo[] = modelsResp?.models ?? [];
  const modelResident = modelsResp?.model_resident ?? null;

  const refreshModels = useCallback(async () => {
    try {
      const next = await fetchModels();
      setInternalModels(next);
      return next;
    } catch {
      return null;
    }
  }, []);

  useEffect(() => {
    if (externalModelsData === undefined) {
      void refreshModels();
      const id = window.setInterval(() => {
        void refreshModels();
      }, 6000);
      return () => window.clearInterval(id);
    }
    return undefined;
  }, [externalModelsData, refreshModels]);

  useEffect(() => {
    const onSync = (ev: Event) => {
      const custom = ev as CustomEvent<{ modelId: string | null; thinking: boolean }>;
      if (custom.detail) {
        setSelectedModelId(custom.detail.modelId);
        setEnableThinking(custom.detail.thinking);
      }
    };
    window.addEventListener(PREF_EVENT, onSync);
    return () => window.removeEventListener(PREF_EVENT, onSync);
  }, []);

  // Reconcile stale model preference if config changed.
  useEffect(() => {
    if (models.length > 0 && selectedModelId && !models.some((m) => m.id === selectedModelId)) {
      setSelectedModelId(null);
      setEnableThinking(false);
      writePrefs(null, false);
    }
  }, [models, selectedModelId]);

  const selectModel = useCallback(
    async (modelId: string | null) => {
      setModelError(null);
      const targetEntry = modelId ? models.find((m) => m.id === modelId) ?? null : null;
      const nextThinking = targetEntry?.supports_thinking ? enableThinking : false;
      setSelectedModelId(modelId);
      setEnableThinking(nextThinking);
      writePrefs(modelId, nextThinking);

      if (modelId) {
        setLoadingModelId(modelId);
        try {
          const loaded = await loadModel(modelId);
          setInternalModels((prev) =>
            prev
              ? {
                  ...prev,
                  model_resident: loaded.model_resident,
                  model_role: loaded.model_role,
                  models: prev.models.map((m) => ({
                    ...m,
                    resident: m.id === loaded.model_resident,
                  })),
                }
              : prev,
          );
          await refreshModels();
        } catch (err) {
          setModelError(err instanceof Error ? err.message : 'Failed loading model');
        } finally {
          setLoadingModelId(null);
        }
      }
    },
    [enableThinking, models, refreshModels],
  );

  const toggleThinking = useCallback(async () => {
    setModelError(null);
    const thinkingCapable = models.find((m) => m.supports_thinking);
    if (!thinkingCapable) return;

    const current = selectedModelId
      ? models.find((m) => m.id === selectedModelId) ?? null
      : models.find((m) => m.resident) ?? models[0] ?? null;

    if (!enableThinking) {
      if (!current?.supports_thinking) {
        setSelectedModelId(thinkingCapable.id);
        setEnableThinking(true);
        writePrefs(thinkingCapable.id, true);
        setLoadingModelId(thinkingCapable.id);
        try {
          await loadModel(thinkingCapable.id);
          await refreshModels();
        } catch (err) {
          setModelError(err instanceof Error ? err.message : 'Failed loading thinking model');
        } finally {
          setLoadingModelId(null);
        }
      } else {
        setEnableThinking(true);
        writePrefs(selectedModelId, true);
      }
    } else {
      setEnableThinking(false);
      writePrefs(selectedModelId, false);
    }
  }, [enableThinking, models, refreshModels, selectedModelId]);

  return {
    models,
    modelResident,
    selectedModelId,
    enableThinking,
    loadingModelId,
    modelError,
    selectModel,
    toggleThinking,
    refreshModels,
  };
}
