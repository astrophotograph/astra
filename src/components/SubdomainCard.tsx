/**
 * Gallery address — Settings → Account (web build only).
 *
 * A user's public galleries can also be served at their own subdomain
 * (`<name>.astra.gallery`), opt-in. This card is the switch. The address
 * itself comes from the server (`subdomainHost` on /api/me): usually the
 * username, or a label an operator set for the account.
 */

import { useState } from "react";
import { toast } from "sonner";
import { Globe, Loader2 } from "lucide-react";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { setSubdomainEnabled, type SessionUser } from "@/lib/auth-web";

interface SubdomainCardProps {
  /** The signed-in user; null while the session is still loading. */
  user: SessionUser | null;
  /** Called with the server's updated identity after a successful change. */
  onChange: (user: SessionUser) => void;
}

export default function SubdomainCard({ user, onChange }: SubdomainCardProps) {
  const [isSaving, setIsSaving] = useState(false);

  const host = user?.subdomainHost ?? null;
  const enabled = user?.subdomainEnabled === true;
  const address = host ? `${window.location.protocol}//${host}` : null;
  const pathAddress = user?.username
    ? `${window.location.host}/@${user.username}`
    : window.location.host;

  const toggle = async (next: boolean) => {
    setIsSaving(true);
    try {
      // The switch shows the server's state, so a refusal leaves it as it was.
      const updated = await setSubdomainEnabled(next);
      onChange(updated);
      toast.success(
        updated.subdomainEnabled
          ? `Your galleries are now at ${updated.subdomainHost ?? host}`
          : "Gallery subdomain switched off",
      );
    } catch (e) {
      toast.error(
        e instanceof Error ? e.message : "Could not change the gallery address",
      );
    } finally {
      setIsSaving(false);
    }
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
          <Globe className="w-5 h-5" />
          Gallery address
        </CardTitle>
        <CardDescription>
          Give your public galleries a web address of their own.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {user === null ? (
          <p className="text-sm text-muted-foreground">Loading…</p>
        ) : address === null ? (
          <p className="text-sm text-muted-foreground">
            {user.username
              ? `The username @${user.username} cannot be used as a web address, so your public galleries stay at ${pathAddress}.`
              : "This account has no username yet, so it has no gallery address."}
          </p>
        ) : (
          <>
            <div className="flex items-center justify-between gap-4">
              <div className="space-y-0.5">
                <Label htmlFor="subdomain-enabled">
                  Serve my public galleries at
                </Label>
                {enabled ? (
                  <a
                    href={address}
                    target="_blank"
                    rel="noreferrer"
                    className="block font-mono text-sm text-indigo-300 hover:underline"
                  >
                    {address}
                  </a>
                ) : (
                  <span className="block font-mono text-sm text-muted-foreground">
                    {address}
                  </span>
                )}
              </div>
              <div className="flex items-center gap-2">
                {isSaving ? (
                  <Loader2 className="w-4 h-4 animate-spin text-muted-foreground" />
                ) : null}
                <Switch
                  id="subdomain-enabled"
                  checked={enabled}
                  disabled={isSaving}
                  onCheckedChange={(next) => void toggle(next)}
                />
              </div>
            </div>
            <p className="text-xs text-muted-foreground">
              {enabled
                ? `Links at ${pathAddress} keep working. Galleries shared with a circle, and signing in, stay on ${window.location.host}.`
                : `Your public galleries are at ${pathAddress}.`}
            </p>
          </>
        )}
      </CardContent>
    </Card>
  );
}
