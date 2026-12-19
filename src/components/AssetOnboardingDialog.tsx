import { useState } from 'react';
import { Download, FolderOpen, HardDriveDownload, RefreshCw } from 'lucide-react';
import { formatBytes } from '../lib/format';
import { ipc } from '../lib/ipc';
import { useI18n } from '../lib/useI18n';
import type { I18nMessages } from '../lib/i18n';
import { useAppStore } from '../store/useAppStore';
import type { AssetImportProgress } from '../types/api';
import { ModalDialog } from './ModalDialog';

export function formatImportStageText(progress: AssetImportProgress, t: I18nMessages): string {
  switch (progress.stage) {
    case 'downloading':
      return t.onboarding.stages.downloading(
        formatBytes(progress.downloadedBytes),
        progress.totalBytes ? formatBytes(progress.totalBytes) : null,
      );
    case 'verifying':
      return t.onboarding.stages.verifying;
    case 'extracting':
      return t.onboarding.stages.extracting;
    case 'converting':
      return t.onboarding.stages.converting(progress.processedFiles, progress.totalFiles);
    case 'finalizing':
      return t.onboarding.stages.finalizing;
    case 'done':
      return t.onboarding.stages.done;
    default:
      return progress.message ?? '';
  }
}

export function computeImportPercent(progress: AssetImportProgress): number {
  switch (progress.stage) {
    case 'downloading':
      if (!progress.totalBytes || progress.totalBytes <= 0) return 15;
      return Math.min(60, Math.round((progress.downloadedBytes / progress.totalBytes) * 60));
    case 'verifying':
      return 64;
    case 'extracting':
      return 70;
    case 'converting':
      if (progress.totalFiles <= 0) return 80;
      return 72 + Math.round((progress.processedFiles / progress.totalFiles) * 24);
    case 'finalizing':
      return 98;
    case 'done':
      return 100;
    default:
      return 0;
  }
}

export function formatImportErrorText(rawError: string, t: I18nMessages): string {
  if (rawError.includes('MISSING_EXTRACTOR')) {
    return t.onboarding.missingExtractorError;
  }
  return rawError;
}

export function AssetOnboardingDialog() {
  const initialized = useAppStore((s) => s.initialized);
  const settings = useAppStore((s) => s.settings);
  const assetPack = useAppStore((s) => s.assetPack);
  const assetImporting = useAppStore((s) => s.assetImporting);
  const assetImportProgress = useAppStore((s) => s.assetImportProgress);
  const assetImportError = useAppStore((s) => s.assetImportError);
  const assetImportFailedSource = useAppStore((s) => s.assetImportFailedSource);
  const importOfficialAssets = useAppStore((s) => s.importOfficialAssets);
  const importLocalAssets = useAppStore((s) => s.importLocalAssets);
  const cancelAssetImport = useAppStore((s) => s.cancelAssetImport);
  const dismissAssetOnboarding = useAppStore((s) => s.dismissAssetOnboarding);
  const updateSettings = useAppStore((s) => s.updateSettings);
  const { t } = useI18n();

  const [installIcon, setInstallIcon] = useState(true);

  const open = initialized && !settings.assetImportPrompted;
  const alreadyHasAssets = Boolean(assetPack?.hasAssets);

  const handleClose = () => {
    if (assetImporting) return;
    void dismissAssetOnboarding();
  };

  const handlePickFile = async () => {
    const file = await ipc.pickAssetPackageFile();
    if (!file) return;
    await importLocalAssets(file, installIcon);
  };

  const handlePickDir = async () => {
    const dirs = await ipc.pickLocalPaths(true, false);
    if (!dirs[0]) return;
    await importLocalAssets(dirs[0], installIcon);
  };

  const handleEnableExisting = async () => {
    await updateSettings({ classicAppearance: true, assetImportPrompted: true });
  };

  return (
    <ModalDialog
      open={open}
      onClose={handleClose}
      closeOnBackdrop={!assetImporting}
      title={alreadyHasAssets ? t.onboarding.alreadyFoundTitle : t.onboarding.title}
      titleId="asset-onboarding-title"
      maxWidth="560px"
    >
      <p style={{ margin: 0, color: 'var(--text-secondary)', fontSize: 13.5, lineHeight: 1.55 }}>
        {alreadyHasAssets
          ? t.onboarding.alreadyFoundDesc(assetPack?.matchedSlots ?? 0, assetPack?.totalSlots ?? 0)
          : t.onboarding.description}
      </p>

      {!alreadyHasAssets && (
        <div style={{ fontSize: 12, color: 'var(--text-muted)', lineHeight: 1.5 }}>
          {t.onboarding.sourceNote}
        </div>
      )}

      {!alreadyHasAssets && !assetImporting && (
        <label style={{ display: 'flex', alignItems: 'center', gap: 8, fontSize: 12.5, cursor: 'pointer' }}>
          <input
            type="checkbox"
            checked={installIcon}
            onChange={(e) => setInstallIcon(e.target.checked)}
          />
          <span>{t.onboarding.installLauncherIcon}</span>
        </label>
      )}

      {assetImporting && assetImportProgress && (
        <div className="asset-import-progress" role="status" aria-live="polite">
          <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12.5 }}>
            <span>{formatImportStageText(assetImportProgress, t)}</span>
            <span style={{ color: 'var(--text-muted)' }}>
              {computeImportPercent(assetImportProgress)}%
            </span>
          </div>
          <div className="progress-track">
            <div
              className="progress-fill"
              style={{ width: `${computeImportPercent(assetImportProgress)}%` }}
            />
          </div>
        </div>
      )}

      {assetImportError && !assetImporting && (
        <div className="asset-import-error" role="alert">
          <div>{formatImportErrorText(assetImportError, t)}</div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
            {assetImportFailedSource === 'official' && (
              <button
                type="button"
                className="btn"
                onClick={() => void importOfficialAssets('fallback', installIcon)}
              >
                <RefreshCw size={13} aria-hidden="true" />
                <span>{t.onboarding.retryMirrorBtn}</span>
              </button>
            )}
            <button type="button" className="btn" onClick={() => void handlePickFile()}>
              <FolderOpen size={13} aria-hidden="true" />
              <span>{t.onboarding.importFileBtn}</span>
            </button>
          </div>
        </div>
      )}

      {!assetImporting && (
        <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>{t.onboarding.laterHint}</div>
      )}

      <div className="dialog-actions" style={{ flexWrap: 'wrap' }}>
        {assetImporting ? (
          <button type="button" className="btn" onClick={() => void cancelAssetImport()}>
            {t.onboarding.cancelBtn}
          </button>
        ) : alreadyHasAssets ? (
          <>
            <button type="button" className="btn" onClick={() => void dismissAssetOnboarding()}>
              {t.onboarding.keepDefaultBtn}
            </button>
            <button type="button" className="btn primary" onClick={() => void handleEnableExisting()}>
              {t.onboarding.enableNowBtn}
            </button>
          </>
        ) : (
          <>
            <button type="button" className="btn" onClick={() => void dismissAssetOnboarding()}>
              {t.onboarding.notNowBtn}
            </button>
            <button type="button" className="btn" onClick={() => void handlePickFile()}>
              <HardDriveDownload size={14} aria-hidden="true" />
              <span>{t.onboarding.importFileBtn}</span>
            </button>
            <button type="button" className="btn" onClick={() => void handlePickDir()}>
              <FolderOpen size={14} aria-hidden="true" />
              <span>{t.onboarding.importDirBtn}</span>
            </button>
            <button
              type="button"
              className="btn primary"
              onClick={() => void importOfficialAssets('official', installIcon)}
            >
              <Download size={14} aria-hidden="true" />
              <span>{t.onboarding.downloadBtn}</span>
            </button>
          </>
        )}
      </div>
    </ModalDialog>
  );
}
