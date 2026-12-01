/**
 * Settings → Mail → Pictures (pictures-in-mail.html, decisions 11 and 12): whether the
 * location and camera details are removed from pictures put in the text (on by default),
 * and what happens to a large photo. Kept on this device (the same place the large-photo
 * question's Do Not Ask Again keeps its answer). Attachments are never changed.
 */

import { useId, useState } from "react";

import {
  currentPictureSettings,
  type LargePhotoChoice,
  type PictureSettings,
  setPictureSettings,
} from "../compose/inlinePictures.ts";
import { Icon } from "../ui/Icon.tsx";

const CHOICES: { choice: LargePhotoChoice; label: string; hint: string | null }[] = [
  { choice: "ask", label: "Ask Each Time", hint: "Recommended." },
  {
    choice: "smaller",
    label: "Always Make Them Smaller",
    hint: "At most 2048 pixels a side, made on this device.",
  },
  { choice: "original", label: "Always Keep The Original Size", hint: null },
];

export function PictureSettingsCard() {
  const id = useId();
  const [settings, setSettings] = useState<PictureSettings>(() => currentPictureSettings());
  const [saved, setSaved] = useState(false);
  const save = (next: PictureSettings) => {
    setPictureSettings(next);
    setSettings(next);
    setSaved(true);
  };
  return (
    <section className="set-card sync-card" aria-labelledby={`${id}-t`}>
      <div className="set-head">
        <span className="set-icon on" aria-hidden="true">
          <Icon name="image" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-t`}>
            Pictures In Messages You Write
          </h2>
          <p className="set-desc">
            For pictures you put in the text. Files you attach are always sent as they are. These
            choices are kept on this device.
          </p>
        </div>
        <span className="sync-saved" aria-live="polite">
          {saved && (
            <>
              <Icon name="check" size="sm" />
              Saved
            </>
          )}
        </span>
      </div>
      <div className="set-body">
        <label className="sync-choice">
          <input
            type="checkbox"
            checked={settings.removeDetails}
            aria-describedby={`${id}-details`}
            onChange={(e) => {
              save({ ...settings, removeDetails: e.target.checked });
            }}
          />
          <span>
            <span>Remove Location And Camera Details</span>
            <span className="sync-choice__hint" id={`${id}-details`}>
              Where and with what a photo was taken. WeMailIt removes them when the message is saved
              or sent; turn this off to keep them.
            </span>
          </span>
        </label>
        <p className="sync-foot" id={`${id}-large`}>
          A large photo is over 2 MB or over 2560 pixels a side.
        </p>
        <div className="sync-choices" role="radiogroup" aria-labelledby={`${id}-large`}>
          {CHOICES.map((c) => (
            <label
              key={c.choice}
              className={`sync-choice${settings.largePhotos === c.choice ? " sync-choice--on" : ""}`}
            >
              <input
                type="radio"
                name={`${id}-large`}
                value={c.choice}
                checked={settings.largePhotos === c.choice}
                aria-describedby={c.hint ? `${id}-${c.choice}` : undefined}
                onChange={() => {
                  save({ ...settings, largePhotos: c.choice });
                }}
              />
              <span>
                <span>{c.label}</span>
                {c.hint && (
                  <span className="sync-choice__hint" id={`${id}-${c.choice}`}>
                    {c.hint}
                  </span>
                )}
              </span>
            </label>
          ))}
        </div>
      </div>
    </section>
  );
}
