import type { OwnerInfo } from "../utils";

interface Props {
  owner: OwnerInfo | null;
}

export function Footer({ owner }: Props) {
  return (
    <footer>
      Shared via <a href="https://astra.gallery">Astra</a>
      {owner && (
        <>
          <span class="sep">&middot;</span>
          <a href={owner.profileUrl}>@{owner.username}</a>
        </>
      )}
    </footer>
  );
}
