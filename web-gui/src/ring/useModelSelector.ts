import { useCallback, useEffect, useState } from 'react';
import { fetchModels, loadModel } from '../api/client';
import { useOptionalSession } from '../api/sessionStore';
import type { ConfiguredModelInfo, LoadModelResponse, ModelsResponse } from '../types';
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
  const session = useOptionalSession();
  const sessionModelsData = session?.modelsData ?? null;
  const sessionRefreshModels = session?.refreshModels;
  const sessionApplyLoadedModel = session?.applyLoadedModel;
  const [internalModels, setInternalModels] = useState<ModelsResponse | null>(null);
  const [selectedModelId, setSelectedModelId] = useState<string | null>(() => readStoredModel());
  const [enableThinking, setEnableThinking] = useState<boolean>(() => readStoredThinking());
  const [loadingModelId, setLoadingModelId] = useState<string | null>(null);
  const [modelError, setModelError] = useState<string | null>(null);

  const modelsResp = sessionModelsData ?? externalModelsData ?? internalModels;
  const models: ConfiguredModelInfo[] = modelsResp?.models ?? [];
  const modelResident = modelsResp?.model_resident ?? null;

  const refreshModels = useCallback(async (): Promise<ModelsResponse | null> => {
    try {
      const next = sessionRefreshModels ? await sessionRefreshModels() : await fetchModels();
      setInternalModels(next);
      return next;
    } catch {
      return null;
    }
  }, [sessionRefreshModels]);

  const applyLoadedLocal = useCallback(
    (loaded: LoadModelResponse) => {
      if (sessionApplyLoadedModel) {
        sessionApplyLoadedModel(loaded);
        return;
      }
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
    },
    [sessionApplyLoadedModel],
  );

  useEffect(() => {
    if (externalModelsData === undefined && !sessionRefreshModels) {
      void refreshModels();
      const id = window.setInterval(() => {
        void refreshModels();
      }, 6000);
      return () => window.clearInterval(id);
    }
    return undefined;
  }, [externalModelsData, sessionRefreshModels, refreshModels]);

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
      const prevSelected = selectedModelId;
      const prevThinking = enableThinking;
      const targetEntry = modelId ? models.find((m) => m.id === modelId) ?? null : null;
      if (modelId && targetEntry?.available === false) {
        setModelError(targetEntry.missing_reason || 'This model file is missing on disk.');
        return;
      }
      const nextThinking = targetEntry?.supports_thinking ? enableThinking : false;
      if (!modelId) {
        setSelectedModelId(null);
        setEnableThinking(false);
        writePrefs(null, false);
        return;
      }
      setLoadingModelId(modelId);
      try {
        const loaded = await loadModel(modelId);
        setSelectedModelId(modelId);
        setEnableThinking(nextThinking);
        writePrefs(modelId, nextThinking);
        applyLoadedLocal(loaded);
        await refreshModels();
      } catch (err) {
        setSelectedModelId(prevSelected);
        setEnableThinking(prevThinking);
        writePrefs(prevSelected, prevThinking);
        setModelError(err instanceof Error ? err.message : 'Failed loading model');
        void refreshModels();
      } finally {
        setLoadingModelId(null);
      }
    },
    [enableThinking, models, refreshModels, selectedModelId, applyLoadedLocal],
  );

  const toggleThinking = useCallback(async () => {
    setModelError(null);
    const thinkingCapable = models.find((m) => m.supports_thinking);
    if (!thinkingCapable) {
      setModelError('Requires a thinking-capable local model (e.g. Gemma 4).');
      return;
    }
    const prevSelected = selectedModelId;
    const prevThinking = enableThinking;

    if (enableThinking) {
      setEnableThinking(false);
      writePrefs(selectedModelId, false);
      return;
    }

    const current = selectedModelId
      ? models.find((m) => m.id === selectedModelId) ?? null
      : models.find((m) => m.resident) ?? models[0] ?? null;

    if (current?.supports_thinking && current.resident) {
      setEnableThinking(true);
      writePrefs(selectedModelId, true);
      return;
    }

    const target = current?.supports_thinking ? current : thinkingCapable;
    if (target.available === false) {
      setModelError(target.missing_reason || 'This model file is missing on disk.');
      return;
    }
    setLoadingModelId(target.id);
    try {
      const loaded = await loadModel(target.id);
      setSelectedModelId(target.id);
      setEnableThinking(true);
      writePrefs(target.id, true);
      applyLoadedLocal(loaded);
      await refreshModels();
    } catch (err) {
      setSelectedModelId(prevSelected);
      setEnableThinking(prevThinking);
      writePrefs(prevSelected, prevThinking);
      setModelError(err instanceof Error ? err.message : 'Failed loading thinking model');
      void refreshModels();
    } finally {
      setLoadingModelId(null);
    }
  }, [enableThinking, models, refreshModels, selectedModelId, applyLoadedLocal]);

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

