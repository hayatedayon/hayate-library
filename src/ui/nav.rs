//! 矢印キー・Home / End での、一覧のカードの移り先。
//!
//! 一覧は何百冊も並ぶので、Tab だけでは遠い。矢印キーで上下左右のカードへ、Home / End で
//! 先頭・末尾へ移れるようにする。どのキーをどこで受けるかは画面 (ui/grid.slint) が決め、
//! ここは移り先を決めるだけ。

/// 一覧の上の端から ↑ で出たとき (検索欄へ戻る)
pub const LEAVE_TOP: i64 = -1;

/// `index` 番目のカードから `key` で移る先。`count` 枚のカードが 1 行に `columns` 枚ずつ
/// 並んでいる。`key` は "left" / "right" / "up" / "down" / "home" / "end"。
/// 移れないとき (一覧の端) は None。上の端から "up" で出たときは [`LEAVE_TOP`]。
/// まだどのカードにもいなければ (`index` が負)、どのキーでも最初のカードから始める
pub fn next_card_index(key: &str, index: i64, count: i64, columns: i64) -> Option<i64> {
    if count <= 0 {
        return None;
    }
    let columns = columns.max(1);
    if index < 0 {
        return Some(if key == "end" { count - 1 } else { 0 });
    }
    let next = match key {
        "left" => index - 1,
        "right" => index + 1,
        "up" => {
            if index < columns {
                return Some(LEAVE_TOP);
            }
            index - columns
        }
        "down" => {
            // 最後の行が欠けているときは、その行の最後のカードへ
            if index + columns >= count {
                return (index / columns < (count - 1) / columns).then_some(count - 1);
            }
            index + columns
        }
        "home" => 0,
        "end" => count - 1,
        _ => return None,
    };
    (next >= 0 && next < count && next != index).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 10 枚を 4 枚ずつ: 0 1 2 3 / 4 5 6 7 / 8 9
    fn step(key: &str, index: i64) -> Option<i64> {
        next_card_index(key, index, 10, 4)
    }

    #[test]
    fn moves_across_and_down_the_grid() {
        assert_eq!(step("right", 1), Some(2));
        assert_eq!(step("left", 1), Some(0));
        assert_eq!(step("down", 1), Some(5));
        assert_eq!(step("up", 5), Some(1));
    }

    #[test]
    fn goes_back_to_the_search_box_from_the_top_row() {
        assert_eq!(step("up", 2), Some(LEAVE_TOP));
    }

    #[test]
    fn goes_to_the_last_card_when_the_row_below_is_short() {
        assert_eq!(step("down", 6), Some(9));
        // もう最後の行にいる
        assert_eq!(step("down", 8), None);
    }

    #[test]
    fn stops_at_the_ends() {
        assert_eq!(step("left", 0), None);
        assert_eq!(step("right", 9), None);
    }

    #[test]
    fn jumps_to_the_first_and_last_cards() {
        assert_eq!(step("home", 6), Some(0));
        assert_eq!(step("end", 2), Some(9));
        assert_eq!(step("home", 0), None);
    }

    #[test]
    fn starts_from_the_first_card_when_none_is_selected() {
        assert_eq!(step("down", -1), Some(0));
        assert_eq!(step("end", -1), Some(9));
        assert_eq!(next_card_index("down", -1, 0, 4), None);
    }

    #[test]
    fn moves_one_at_a_time_in_the_list_view() {
        assert_eq!(next_card_index("down", 3, 10, 1), Some(4));
        assert_eq!(next_card_index("up", 3, 10, 1), Some(2));
        assert_eq!(next_card_index("up", 0, 10, 1), Some(LEAVE_TOP));
    }
}
