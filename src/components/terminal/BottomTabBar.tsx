import { BOTTOM_TABS, type BottomTab } from '@/lib/constants';

interface BottomTabBarProps {
  activeTab: string | null;
  onTabChange: (tab: string | null) => void;
  tabs?: BottomTab[];
}

export default function BottomTabBar({ activeTab, onTabChange, tabs }: BottomTabBarProps) {
  const resolvedTabs = tabs ?? BOTTOM_TABS;

  return (
    // 终端栏窄的时候（「Agent 占主区域」把终端收进右侧固定栏，最低 300px）药丸放不下：
    // 让这一行横向滚动，而不是被父级 overflow-hidden 裁掉半截。
    // 不铺 bg-surface-sunken：那条近黑底会在终端下方压出一道色带，跟终端本身断成两块；
    // 直接透出父级 bg-surface，选中 / 悬停靠药丸自己的 fill 底区分。
    // 上方留白 10px：终端画面已贴住容器底部（见 TerminalInstanceManager 里
    // 的 margin-top:auto + .xterm padding），最后一行与按钮之间的净距离
    // = 这 10px + 终端自带的 4px 底 padding，改这里即可精确加减。
    // 下边仍保持 4px，药丸在窗口底部的位置不变。
    <div className="flex flex-shrink-0 items-center gap-1 px-2 pt-[10px] pb-1 overflow-x-auto">
      {resolvedTabs.map((tab) => {
        const isActive = activeTab === tab.id;
        return (
          <button
            key={tab.id}
            type="button"
            onClick={() => onTabChange(isActive ? null : tab.id)}
            className={`inline-flex flex-shrink-0 items-center h-7 gap-1.5 whitespace-nowrap rounded-lg px-3 text-body transition-colors pressable focus-ring ${
              isActive
                ? 'bg-fill text-fg'
                : 'text-fg-secondary hover:bg-fill-soft hover:text-fg'
            }`}
          >
            <svg className="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
              <path strokeLinecap="round" strokeLinejoin="round" strokeWidth={1.5} d={tab.icon} />
            </svg>
            {tab.label}
          </button>
        );
      })}
    </div>
  );
}
