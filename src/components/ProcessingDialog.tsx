/**
 * The processing form (`ProcessForm`) in a dialog of its own. The image
 * viewer no longer uses this: its form is in the Adjust panel.
 */

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Wand2 } from "lucide-react";
import { ProcessForm, type ProcessFormProps } from "@/components/ProcessForm";

type ProcessingDialogProps = Omit<ProcessFormProps, "onClose"> & {
  onOpenChange: (open: boolean) => void;
};

export function ProcessingDialog({
  open,
  onOpenChange,
  ...form
}: ProcessingDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-[500px]">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Wand2 className="w-5 h-5" />
            Process Image
          </DialogTitle>
          <DialogDescription>
            Apply stretch and enhancements to your FITS image. The processed
            image will be saved alongside the original.
          </DialogDescription>
        </DialogHeader>
        <ProcessForm
          open={open}
          onClose={() => onOpenChange(false)}
          {...form}
        />
      </DialogContent>
    </Dialog>
  );
}
