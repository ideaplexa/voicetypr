import { Brandmark } from "@/components/Brandmark";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import {
  footerNavScreens,
  mainNavScreens,
  resolveScreen,
  tuningNavScreens,
  type ScreenDefinition,
  type ScreenId,
} from "@/components/navigation";
import {
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  useSidebar,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarTrigger,
  Sidebar as SidebarPrimitive,
} from "@/components/ui/sidebar";
import { useLicense } from "@/contexts/LicenseContext";
import { useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { Lock, PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { SidebarStatusBar, licenseState } from "@/components/SidebarStatusBar";
import { isMacOS } from "@/lib/platform";
import { cn } from "@/lib/utils";

const railTooltipClass =
  "rounded-[6px] px-[9px] py-[5px] text-[12px] leading-[normal] font-medium shadow-[0_4px_12px_#00000026] [&>[aria-hidden=true]]:hidden";

export function SidebarToggleControl({ className }: { className?: string }) {
  const { state } = useSidebar();
  const Icon = state === "expanded" ? PanelLeftClose : PanelLeftOpen;
  return (
    <span className={cn("relative inline-flex size-7 shrink-0", className)}>
      <SidebarTrigger
        title="Toggle sidebar"
        className={cn(
          "size-7 rounded-[7px] text-muted-foreground [&>svg]:hidden",
          state === "collapsed" && "bg-foreground/[0.04]",
        )}
      />
      <Icon
        aria-hidden="true"
        className="pointer-events-none absolute left-[6px] top-[6px] size-4 text-muted-foreground"
      />
    </span>
  );
}

interface SidebarProps {
  activeSection: ScreenId;
  onSectionChange: (section: ScreenId) => void;
}

export function Sidebar({ activeSection, onSectionChange }: SidebarProps) {
  const { status } = useLicense();
  const { state } = useSidebar();
  const collapsed = state === "collapsed";
  const license = licenseState(status, status?.trial_days_left ?? -1);
  const destination = resolveScreen(activeSection);
  const current = destination.screen === "capabilities" ? "help" : destination.screen;
  const { policy } = useEnterprisePolicy();
  const localOnlyLabel = policy.local_only_enforced ? "Local-only · Managed" : "Local-only";

  return (
    <SidebarPrimitive
      collapsible="icon"
      data-pencil-name="Sidebar"
      className={cn("bg-sidebar border-r border-border", isMacOS ? "pt-[44px]" : "pt-3")}
    >
      <SidebarHeader
        className={cn(
          isMacOS
            ? cn("gap-0", collapsed ? "items-center px-0 pb-3 pt-0" : "px-[18px] pb-4 pt-1")
            : collapsed
              ? "flex-col items-center gap-2 px-0 pb-3 pt-1"
              : "flex-row items-center justify-between gap-2 pb-3.5 pl-[18px] pr-[10px] pt-1",
        )}
      >
        <Tooltip>
          <TooltipTrigger
            render={
              <button
                type="button"
                onClick={() => onSectionChange("history")}
                aria-label="Voicetypr History"
                className={cn(
                  "focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 flex items-center gap-2 rounded-[8px] p-0 text-left hover:bg-sidebar-accent",
                  collapsed ? "size-9 justify-center" : isMacOS ? "w-full" : "min-w-0 flex-1",
                )}
              />
            }
          >
            <Brandmark className="size-[22px] shrink-0 text-foreground" />
            <span
              className={collapsed ? "sr-only" : "truncate text-sm leading-[normal] font-semibold"}
            >
              Voicetypr
            </span>
          </TooltipTrigger>
          <TooltipContent
            role="tooltip"
            side="right"
            sideOffset={8}
            hidden={!collapsed}
            className={railTooltipClass}
          >
            Voicetypr History
          </TooltipContent>
        </Tooltip>
        {!isMacOS ? <SidebarToggleControl /> : null}
      </SidebarHeader>
      <SidebarContent className={cn("gap-0 overflow-y-auto", collapsed ? "px-0" : "px-[10px]")}>
        <nav aria-label="Main navigation">
          <NavGroup
            items={mainNavScreens}
            activeSection={current}
            onSectionChange={onSectionChange}
          />
          <div
            data-pencil-name="Divider"
            className={cn(
              "mx-auto",
              collapsed ? "w-10 px-2 py-[9px]" : "w-full px-[10px] py-[11px]",
            )}
          >
            <div role="separator" className="h-px bg-border" />
          </div>
          <NavGroup
            items={tuningNavScreens}
            activeSection={current}
            onSectionChange={onSectionChange}
          />
        </nav>
      </SidebarContent>
      <SidebarFooter className={cn("gap-0.5 pb-3", collapsed ? "items-center px-0" : "px-[10px]")}>
        <nav aria-label="Support navigation">
          <NavGroup
            items={footerNavScreens}
            activeSection={current}
            onSectionChange={onSectionChange}
          />
        </nav>
        {policy.local_only ? (
          <button
            type="button"
            onClick={() => onSectionChange("storage")}
            aria-label={localOnlyLabel}
            title={localOnlyLabel}
            className={cn(
              "flex items-center gap-[10px] rounded-[8px] py-[7px] text-[12px] font-medium text-muted-foreground hover:bg-sidebar-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
              collapsed ? "h-[34px] w-[40px] justify-center" : "w-full px-[10px] text-left",
            )}
          >
            <Lock aria-hidden className="size-3.5 shrink-0 text-sage" />
            {collapsed ? null : <span className="truncate">{localOnlyLabel}</span>}
          </button>
        ) : null}
        <SidebarStatusBar
          license={license}
          collapsed={collapsed}
          onOpenLicense={() => onSectionChange("license")}
        />
      </SidebarFooter>
    </SidebarPrimitive>
  );
}

function NavGroup({
  items,
  activeSection,
  onSectionChange,
}: {
  items: ScreenDefinition[];
  activeSection: string;
  onSectionChange: (section: ScreenId) => void;
}) {
  return (
    <SidebarGroup className="p-0">
      <SidebarGroupContent>
        <SidebarMenu className="gap-0.5 group-data-[collapsible=icon]:items-center">
          {items.map((item) => (
            <SidebarNavItem
              key={item.id}
              item={item}
              active={activeSection === item.id}
              onSelect={onSectionChange}
            />
          ))}
        </SidebarMenu>
      </SidebarGroupContent>
    </SidebarGroup>
  );
}

function SidebarNavItem({
  item,
  active,
  onSelect,
}: {
  item: ScreenDefinition;
  active: boolean;
  onSelect: (section: ScreenId) => void;
}) {
  const Icon = item.icon;
  const { state } = useSidebar();
  return (
    <SidebarMenuItem>
      <SidebarMenuButton
        size="sm"
        tooltip={{
          role: "tooltip",
          children: item.label,
          sideOffset: 8,
          className: railTooltipClass,
        }}
        aria-label={item.label}
        isActive={active}
        aria-current={active ? "page" : undefined}
        onClick={() => onSelect(item.id)}
        className={cn(
          "group-data-[collapsible=icon]:size-[40px]! group-data-[collapsible=icon]:h-[34px]! group-data-[collapsible=icon]:p-0! group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:gap-0 h-auto gap-[10px] rounded-[8px] px-[10px] py-[7px] text-[13px] leading-[normal] font-medium [&>svg]:size-4 group-data-[collapsible=icon]:[&>svg]:size-[17px] focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 text-muted-foreground transition-colors [&>svg]:text-muted-foreground",
          active
            ? "data-active:bg-card data-active:font-semibold data-active:text-foreground data-active:shadow-[0_1px_2px_#0000000f] data-active:hover:bg-card dark:data-active:bg-[#2A2A2D] dark:data-active:hover:bg-[#2A2A2D] dark:data-active:shadow-[inset_0_0_0_1px_#FFFFFF0F] data-active:[&>svg]:text-sage"
            : "hover:bg-sidebar-accent hover:text-foreground",
        )}
      >
        <Icon />
        <span className={state === "collapsed" ? "sr-only" : undefined}>{item.label}</span>
      </SidebarMenuButton>
    </SidebarMenuItem>
  );
}
