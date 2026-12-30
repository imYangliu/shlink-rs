import { useState } from 'react';
import type { ShlinkApiClient } from '../api/client';
import type { ShortUrl } from '../api/types';
import { copyToClipboard } from '../utils/format';
import { CopyIcon, ExternalIcon } from './Icons';
import { Modal } from './Modal';
import { useToast } from './Toast';

interface QrCodeModalProps {
  open: boolean;
  client: ShlinkApiClient;
  shortUrl: ShortUrl | null;
  onClose: () => void;
}

export function QrCodeModal({ open, client, shortUrl, onClose }: QrCodeModalProps) {
  const { notify } = useToast();
  const [format, setFormat] = useState<'png' | 'svg' | 'webp'>('png');
  const [size, setSize] = useState(300);
  const [margin, setMargin] = useState(0);
  const [errorCorrection, setErrorCorrection] = useState<'L' | 'M' | 'Q' | 'H'>('L');
  const [color, setColor] = useState('#000000');
  const [bgColor, setBgColor] = useState('#ffffff');
  const [imgError, setImgError] = useState(false);

  if (!shortUrl) return null;

  const qrUrl = client.getQrCodeUrl(shortUrl.shortUrl, {
    size,
    margin,
    format,
    errorCorrection,
    color,
    bgColor,
  });

  const handleCopy = async () => {
    const absUrl = qrUrl.startsWith('http') ? qrUrl : `${window.location.origin}${qrUrl}`;
    const ok = await copyToClipboard(absUrl);
    notify(ok ? 'QR image URL copied' : 'Copy failed', ok ? 'success' : 'error');
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      size="lg"
      title={`QR Code · ${shortUrl.shortCode}`}
      subtitle={shortUrl.shortUrl}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={() => void handleCopy()}>
            <CopyIcon />
            <span>Copy QR URL</span>
          </button>
          <a
            href={qrUrl}
            download={`${shortUrl.shortCode}.${format}`}
            className="btn btn-primary"
            target="_blank"
            rel="noreferrer"
          >
            <ExternalIcon />
            <span>Download {format.toUpperCase()}</span>
          </a>
        </>
      }
    >
      <div className="qr-layout">
        <div className="qr-preview-box">
          {imgError ? (
            <div className="alert alert-error">
              Unable to render QR image from <code>{qrUrl}</code>.
            </div>
          ) : (
            <img
              key={qrUrl}
              src={qrUrl}
              alt={`QR code for ${shortUrl.shortUrl}`}
              className="qr-img"
              onLoad={() => setImgError(false)}
              onError={() => setImgError(true)}
            />
          )}
        </div>

        <div className="form-stack">
          <div className="grid-2">
            <div className="field">
              <label htmlFor="qr-format">Format</label>
              <select
                id="qr-format"
                className="input"
                value={format}
                onChange={(e) => {
                  setImgError(false);
                  setFormat(e.target.value as 'png' | 'svg' | 'webp');
                }}
              >
                <option value="png">PNG</option>
                <option value="svg">SVG</option>
                <option value="webp">WEBP</option>
              </select>
            </div>

            <div className="field">
              <label htmlFor="qr-ecc">Error Correction</label>
              <select
                id="qr-ecc"
                className="input"
                value={errorCorrection}
                onChange={(e) => {
                  setImgError(false);
                  setErrorCorrection(e.target.value as 'L' | 'M' | 'Q' | 'H');
                }}
              >
                <option value="L">L (7%)</option>
                <option value="M">M (15%)</option>
                <option value="Q">Q (25%)</option>
                <option value="H">H (30%)</option>
              </select>
            </div>
          </div>

          <div className="grid-2">
            <div className="field">
              <label htmlFor="qr-size">Size ({size}px)</label>
              <input
                id="qr-size"
                type="range"
                min="100"
                max="600"
                step="25"
                value={size}
                onChange={(e) => {
                  setImgError(false);
                  setSize(Number(e.target.value));
                }}
              />
            </div>

            <div className="field">
              <label htmlFor="qr-margin">Margin ({margin}px)</label>
              <input
                id="qr-margin"
                type="range"
                min="0"
                max="40"
                step="2"
                value={margin}
                onChange={(e) => {
                  setImgError(false);
                  setMargin(Number(e.target.value));
                }}
              />
            </div>
          </div>

          <div className="grid-2">
            <div className="field">
              <label htmlFor="qr-color">Foreground</label>
              <input
                id="qr-color"
                type="color"
                className="input color-input"
                value={color}
                onChange={(e) => {
                  setImgError(false);
                  setColor(e.target.value);
                }}
              />
            </div>
            <div className="field">
              <label htmlFor="qr-bg">Background</label>
              <input
                id="qr-bg"
                type="color"
                className="input color-input"
                value={bgColor}
                onChange={(e) => {
                  setImgError(false);
                  setBgColor(e.target.value);
                }}
              />
            </div>
          </div>

          <div className="muted-text text-xs mono break-all">{qrUrl}</div>
        </div>
      </div>
    </Modal>
  );
}
