import type { OwnerInfo } from "../utils";

interface Props {
  owner: OwnerInfo | null;
}

export function TopBar({ owner }: Props) {
  return (
    <div class="topbar">
      <a href="https://astra.gallery" class="wordmark">
        astra.gallery
      </a>
      {owner && (
        <a href={owner.profileUrl} class="user-link">
          @{owner.username}
        </a>
      )}
    </div>
  );
}
