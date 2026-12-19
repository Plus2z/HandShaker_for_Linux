import { useEffect, useState, type ReactNode } from 'react';
import { useAppStore } from '../store/useAppStore';

export function useClassicAsset(slot: string): string | null {
  const classicAppearance = useAppStore((s) => s.settings.classicAppearance);
  const url = useAppStore((s) => s.assetPack?.slots[slot] ?? null);
  return classicAppearance && url ? url : null;
}

interface AssetIconProps {
  slot: string;
  size?: number;
  className?: string;
  fallback: ReactNode;
}

export function AssetIcon({ slot, size = 16, className = '', fallback }: AssetIconProps) {
  const url = useClassicAsset(slot);
  const [failedUrl, setFailedUrl] = useState<string | null>(null);

  useEffect(() => {
    setFailedUrl(null);
  }, [url]);

  if (!url || failedUrl === url) {
    return <>{fallback}</>;
  }

  return (
    <img
      src={url}
      width={size}
      height={size}
      alt=""
      aria-hidden="true"
      className={`asset-icon ${className}`.trim()}
      onError={() => setFailedUrl(url)}
    />
  );
}

interface ClassicEmptyStateProps {
  slot: string;
  message: string;
  compact?: boolean;
}

interface ClassicSettingsGearIconProps {
  fallback: ReactNode;
}

export function ClassicSettingsGearIcon({ fallback }: ClassicSettingsGearIconProps) {
  const url = useClassicAsset('navSettings');
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  const [isButtonSheet, setIsButtonSheet] = useState(false);

  useEffect(() => {
    setFailedUrl(null);
    setIsButtonSheet(false);
  }, [url]);

  if (!url || failedUrl === url) {
    return <>{fallback}</>;
  }

  return (
    <span className="classic-nav-gear-badge" aria-hidden="true">
      <img
        src={url}
        alt=""
        className={`asset-icon ${isButtonSheet ? 'is-button-sheet' : ''}`.trim()}
        onLoad={(e) => {
          const { naturalWidth, naturalHeight } = e.currentTarget;
          setIsButtonSheet(naturalHeight > 0 && naturalWidth > naturalHeight * 1.2);
        }}
        onError={() => setFailedUrl(url)}
      />
    </span>
  );
}

export function ClassicEmptyState({ slot, message, compact = false }: ClassicEmptyStateProps) {
  const url = useClassicAsset(slot);
  const [failedUrl, setFailedUrl] = useState<string | null>(null);

  useEffect(() => {
    setFailedUrl(null);
  }, [url]);

  if (!url || failedUrl === url) {
    return <p style={{ margin: 0, color: 'var(--text-muted)', fontSize: compact ? 12.5 : undefined }}>{message}</p>;
  }

  return (
    <div className="hs-empty-state" style={compact ? { padding: '18px 8px' } : undefined}>
      <img
        src={url}
        alt=""
        aria-hidden="true"
        className="hs-empty-state-img"
        style={compact ? { maxWidth: 96, maxHeight: 96 } : undefined}
        onError={() => setFailedUrl(url)}
      />
      <div style={{ fontSize: compact ? 12.5 : 13.5 }}>{message}</div>
    </div>
  );
}
