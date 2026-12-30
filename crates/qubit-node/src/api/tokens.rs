use super::{object, Address, Api, Failure, Json};
use qubit_core::state::TokenInfo;

fn describe(token: TokenInfo<'_>) -> Json {
    object([
        ("asset_id", u64::from(token.id).into()),
        ("creator", Json::hex(&token.creator.0)),
        ("name", token.metadata.name().into()),
        ("symbol", token.metadata.symbol().into()),
        ("decimals", u64::from(token.metadata.decimals()).into()),
        ("supply", Json::amount(token.supply)),
        ("fixed_supply", true.into()),
    ])
}

impl Api {
    pub(super) fn tokens(&self, query: &str) -> Result<Json, Failure> {
        let mut after = None;
        let mut limit = None;
        for pair in query.split('&').filter(|s| !s.is_empty()) {
            let (key, raw) = pair
                .split_once('=')
                .ok_or(Failure::BadRequest("bad query"))?;
            let n: u32 = raw.parse().map_err(|_| Failure::BadRequest("bad number"))?;
            match key {
                "after" if after.is_none() => after = Some(n),
                "limit" if limit.is_none() && (1..=50).contains(&n) => limit = Some(n),
                _ => return Err(Failure::BadRequest("expected after and limit (1-50)")),
            }
        }
        let engine = self.consensus.lock().unwrap();
        let page = engine
            .state()
            .tokens_after(after.unwrap_or(1))
            .ok_or(Failure::NotFound("issued assets not active"))?
            .take(limit.unwrap_or(20) as usize);
        Ok(object([("assets", Json::list(page.map(describe)))]))
    }

    pub(super) fn token(&self, raw: &str, owner: Option<&str>) -> Result<Json, Failure> {
        let id = raw
            .parse()
            .map_err(|_| Failure::BadRequest("bad asset ID"))?;
        let engine = self.consensus.lock().unwrap();
        let state = engine.state();
        let missing = Failure::NotFound("unknown or inactive asset");
        if let Some(raw) = owner {
            let address = Address::from_hex(raw).map_err(|_| Failure::BadRequest("bad address"))?;
            let balance = state.asset_balance(id, address).ok_or(missing)?;
            return Ok(object([
                ("asset_id", u64::from(id).into()),
                ("address", Json::hex(&address.0)),
                ("balance", Json::amount(balance)),
            ]));
        }
        Ok(describe(state.token(id).ok_or(missing)?))
    }
}
