// The hover peek: a compact list of things Clickiee can do with the words
// under the pointer, in plain language.

import { TextSelect } from "lucide-react";
import type { ActionId, Peek } from "../../ipc/types";
import { OfferIcon } from "../offers/OfferIcon";
import { PaperPlane } from "../cursor/PaperPlane";
import "./peek.css";

export function PeekBubble({ peek, onChoose, onCopy }: {
  peek: Peek; onChoose: (action: ActionId | null) => void; onCopy: () => void;
}) {
  return <div className="peek reveal" role="menu" aria-label="Suggestions from Clickiee">
    <header className="peek-heading">
      <PaperPlane size={14} />
      <span className="peek-phrase" title={peek.phrase}>{peek.draft ? "Your prompt" : peek.phrase ? "“" + peek.phrase + "”" : peek.app}</span>
    </header>
    <ul className="peek-offers">
      {peek.copy && <li>
        <button role="menuitem" className="peek-offer" title="Copies the highlighted text, then restores your clipboard." onClick={onCopy}>
          <TextSelect size={15} />
          <span>Use the highlighted text</span>
        </button>
      </li>}
      {peek.offers.map(offer => <li key={offer.action}>
        <button role="menuitem" className="peek-offer" title={offer.detail} onClick={() => onChoose(offer.action)}>
          <OfferIcon action={offer.action} />
          <span>{offer.label}</span>
        </button>
      </li>)}
    </ul>
    <button className="peek-more" onClick={() => onChoose(null)}>
      Something else&hellip; <kbd>Alt</kbd><kbd>Shift</kbd><kbd>C</kbd>
    </button>
  </div>;
}
