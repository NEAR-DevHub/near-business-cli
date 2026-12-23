//! Limit order terms. Mirrors the web app's `limit-order-form.ts`, with exact
//! integer arithmetic.

use num_bigint::BigUint;

use crate::amounts::{Decimal, div_ceil, pow10};

/// Which of the two amounts was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmountSide {
    Sell,
    Receive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderSide {
    Buy,
    Sell,
}

/// Mirrors the web app's `STABLECOIN` pattern.
fn is_stablecoin(symbol: &str) -> bool {
    let symbol = symbol.to_uppercase();
    symbol.starts_with("USD")
        || ["PYUSD", "RLUSD", "FDUSD", "TUSD", "GUSD", "DAI", "XDAI"].contains(&symbol.as_str())
}

/// Direction follows from the tokens: prices are stated in the stablecoin.
/// With two stablecoins or none, the token received is the one being bought.
pub fn order_side(sell_symbol: &str, receive_symbol: &str) -> OrderSide {
    if is_stablecoin(receive_symbol) && !is_stablecoin(sell_symbol) {
        OrderSide::Sell
    } else {
        OrderSide::Buy
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderTerms {
    /// What the treasury pays, in smallest units.
    pub pay: BigUint,
    /// What the treasury receives, in smallest units.
    pub get: BigUint,
}

/// Terms for the given amount at `price`, rounded as 1Click does: the base
/// amount is exact, what a sell receives is rounded down and what a buy pays
/// is rounded up. Never pays more than a given sell amount. `None` when an
/// amount rounds to zero.
pub fn order_terms(
    side: OrderSide,
    amount_side: AmountSide,
    amount: &BigUint,
    price: &Decimal,
    pay_decimals: u8,
    get_decimals: u8,
) -> Option<OrderTerms> {
    if price.is_zero() {
        return None;
    }
    let pay_unit = pow10(pay_decimals.into());
    let get_unit = pow10(get_decimals.into());
    let price_scale = pow10(price.scale);
    let price = &price.digits;

    let (pay, get) = match side {
        OrderSide::Sell => {
            // get = pay * price
            let (up, down) = (price * &get_unit, &price_scale * &pay_unit);
            let pay = match amount_side {
                AmountSide::Sell => amount.clone(),
                AmountSide::Receive => div_ceil(&(amount * &down), &up),
            };
            let get = &pay * up / down;
            (pay, get)
        }
        OrderSide::Buy => {
            // pay = get * price
            let (up, down) = (price * &pay_unit, &price_scale * &get_unit);
            let get = match amount_side {
                AmountSide::Sell => amount * &down / &up,
                AmountSide::Receive => amount.clone(),
            };
            let pay = div_ceil(&(&get * up), &down);
            (pay, get)
        }
    };
    let zero = BigUint::from(0u8);
    (pay > zero && get > zero).then_some(OrderTerms { pay, get })
}

/// Price of a swap of `pay` for `get`, in the pair's quote token.
pub fn price_of(side: OrderSide, pay: f64, get: f64) -> Option<f64> {
    let price = match side {
        OrderSide::Sell => get / pay,
        OrderSide::Buy => pay / get,
    };
    (price.is_finite() && price > 0.0).then_some(price)
}

/// A price with six significant digits, and at least cents.
pub fn format_price(price: f64) -> String {
    let magnitude = price.log10().floor() as i32;
    let decimals = (5 - magnitude).max(2) as usize;
    let text = format!("{price:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(
        side: OrderSide,
        amount_side: AmountSide,
        amount: &str,
        price: &str,
        (pay_decimals, get_decimals): (u8, u8),
    ) -> Option<(String, String)> {
        let amount_decimals = match amount_side {
            AmountSide::Sell => pay_decimals,
            AmountSide::Receive => get_decimals,
        };
        order_terms(
            side,
            amount_side,
            &Decimal::parse(amount).unwrap().to_units(amount_decimals),
            &Decimal::parse(price).unwrap(),
            pay_decimals,
            get_decimals,
        )
        .map(|t| {
            (
                crate::amounts::format_units(&t.pay, pay_decimals),
                crate::amounts::format_units(&t.get, get_decimals),
            )
        })
    }

    fn pair(pay: &str, get: &str) -> Option<(String, String)> {
        Some((pay.to_string(), get.to_string()))
    }

    #[test]
    fn prices_are_stated_in_the_stablecoin() {
        assert_eq!(order_side("NEAR", "USDC"), OrderSide::Sell);
        assert_eq!(order_side("USDC", "NEAR"), OrderSide::Buy);
        assert_eq!(order_side("NEAR", "BTC"), OrderSide::Buy);
        assert_eq!(order_side("USDC", "USDT"), OrderSide::Buy);
        assert_eq!(order_side("NEAR", "xDAI"), OrderSide::Sell);
    }

    #[test]
    fn sell_orders() {
        let near_usdc = (24, 6);
        let sell = OrderSide::Sell;
        assert_eq!(
            terms(sell, AmountSide::Sell, "10", "2.5", near_usdc),
            pair("10", "25")
        );
        assert_eq!(
            terms(sell, AmountSide::Receive, "25", "2.5", near_usdc),
            pair("10", "25")
        );
        // What is received is rounded down to what USDC can express.
        assert_eq!(
            terms(sell, AmountSide::Sell, "1", "2.3456789", near_usdc),
            pair("1", "2.345678")
        );
        assert_eq!(
            terms(sell, AmountSide::Receive, "1", "3", near_usdc),
            pair("0.333333333333333333333334", "1")
        );
    }

    #[test]
    fn buy_orders_never_pay_more_than_given() {
        let usdc_near = (6, 24);
        let buy = OrderSide::Buy;
        assert_eq!(
            terms(buy, AmountSide::Receive, "10", "2.5", usdc_near),
            pair("25", "10")
        );
        assert_eq!(
            terms(buy, AmountSide::Sell, "1", "3", usdc_near),
            pair("1", "0.333333333333333333333333")
        );
        let (pay, _) = terms(buy, AmountSide::Sell, "100", "64321.987", (6, 8)).unwrap();
        assert!(pay.parse::<f64>().unwrap() <= 100.0);
    }

    #[test]
    fn terms_need_a_price_and_a_nonzero_result() {
        assert_eq!(
            terms(OrderSide::Sell, AmountSide::Sell, "1", "0", (24, 6)),
            None
        );
        assert_eq!(
            terms(OrderSide::Sell, AmountSide::Sell, "0.0000001", "1", (24, 6)),
            None
        );
    }

    #[test]
    fn prices_keep_six_digits() {
        assert_eq!(format_price(2.0934567), "2.09346");
        assert_eq!(format_price(97123.456), "97123.46");
        assert_eq!(format_price(0.000021345678), "0.0000213457");
        assert_eq!(format_price(2.0), "2");
        assert_eq!(format_price(100.0), "100");
        assert_eq!(price_of(OrderSide::Sell, 10.0, 20.0), Some(2.0));
        assert_eq!(price_of(OrderSide::Buy, 20.0, 10.0), Some(2.0));
        assert_eq!(price_of(OrderSide::Buy, 20.0, 0.0), None);
    }
}
