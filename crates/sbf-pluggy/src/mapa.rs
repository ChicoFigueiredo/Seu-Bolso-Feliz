//! Do objeto bruto da Pluggy ao que o inventário guarda. Puro. É o que o `pluggy-sync` e o
//! `pluggy-bruto.ts` faziam: o `type` (DEBIT/CREDIT) diz a direção, não o sinal do `amount`
//! (o cartão inverte), e a compra no cartão vale pela data da compra.

use serde::Deserialize;
use serde_json::Value;

/// Uma conta, como `/accounts` devolve.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Conta {
    pub id: String,
    pub item_id: String,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub tipo: String,
    pub subtype: Option<String>,
    pub number: Option<String>,
    /// O titular, quando o banco informa.
    pub owner: Option<String>,
    /// A moeda da conta; sem ela, real.
    pub currency_code: Option<String>,
}

impl Conta {
    #[must_use]
    pub fn cartao(&self) -> bool {
        self.tipo == "CREDIT"
    }

    /// O nome de exibição (`conta-nome.ts`): há banco com dezenas de subcontas de mesmo nome,
    /// e corrente e poupança com o mesmo número.
    #[must_use]
    pub fn nome_de_exibicao(&self) -> String {
        let base = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let mut nome = base.unwrap_or("Conta").to_owned();
        if self
            .subtype
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("SAVINGS_ACCOUNT"))
        {
            nome.push_str(" Poupança");
        }
        if let Some(n) = self
            .number
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            nome.push_str(" · ");
            nome.push_str(n);
        }
        nome
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Parte {
    name: Option<String>,
    document_number: Option<Documento>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Documento {
    value: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Pagamento {
    payer: Option<Parte>,
    receiver: Option<Parte>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Cartao {
    installment_number: Option<i64>,
    total_installments: Option<i64>,
    total_amount: Option<f64>,
    purchase_date: Option<String>,
    bill_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Comerciante {
    name: Option<String>,
    business_name: Option<String>,
    cnpj: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Transacao {
    id: String,
    #[serde(rename = "type")]
    tipo: Option<String>,
    amount: Option<f64>,
    /// A moeda de `amount`, que numa compra internacional não é a da conta.
    currency_code: Option<String>,
    /// O valor na moeda da conta, quando há conversão.
    amount_in_account_currency: Option<f64>,
    date: Option<String>,
    description: Option<String>,
    description_raw: Option<String>,
    category: Option<String>,
    payment_data: Option<Pagamento>,
    credit_card_metadata: Option<Cartao>,
    merchant: Option<Comerciante>,
}

/// A parcela de uma compra no cartão.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parcela {
    pub numero: i64,
    pub total: i64,
    pub descricao: String,
    pub valor_centavos: i64,
}

/// O que a fonte disse em outra moeda, antes da conversão.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Original {
    pub moeda: String,
    /// Com o mesmo sinal de [`Registro::valor_centavos`].
    pub valor_centavos: i64,
}

/// Uma transação pronta para o inventário.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registro {
    pub external_ref: String,
    /// `compra`, `estorno`, `credito` ou `debito`, antes da classificação.
    pub tipo: &'static str,
    pub data: String,
    pub data_tipo: &'static str,
    pub ciclo: String,
    /// Positivo entrou, negativo saiu. Sempre na moeda da conta.
    pub valor_centavos: i64,
    /// Só quando a transação veio noutra moeda e o valor convertido é diferente.
    pub original: Option<Original>,
    pub descricao: Option<String>,
    pub fornecedor: Option<String>,
    pub categoria: Option<String>,
    pub conta: String,
    pub contraparte: Option<String>,
    pub contraparte_doc: Option<String>,
    pub data_compra: Option<String>,
    pub merchant_cnpj: Option<String>,
    pub fatura_ref: Option<String>,
    pub parcela: Option<Parcela>,
}

/// Centavos em módulo.
fn centavos(valor: f64) -> i64 {
    // Os valores cabem em i64 com folga.
    (valor.abs() * 100.0).round() as i64
}

fn limpo(texto: Option<&str>) -> Option<String> {
    let t = texto?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

/// Os dez primeiros caracteres, se são uma data.
fn dia(texto: Option<&str>) -> Option<String> {
    let d = texto?.get(..10)?;
    let b = d.as_bytes();
    let forma = b.iter().enumerate().all(|(i, c)| match i {
        4 | 7 => *c == b'-',
        _ => c.is_ascii_digit(),
    });
    forma.then(|| d.to_owned())
}

impl Transacao {
    /// A moeda de `amount`, se não é a da conta.
    fn moeda_estrangeira(&self, conta: &Conta) -> Option<&str> {
        let da_conta = conta.currency_code.as_deref().unwrap_or("BRL");
        self.currency_code
            .as_deref()
            .filter(|m| !m.eq_ignore_ascii_case(da_conta))
    }

    /// O valor na moeda da conta. `None` sem valor, ou em moeda estrangeira sem conversão.
    fn valor_na_conta(&self, conta: &Conta) -> Option<f64> {
        let convertido = self.amount_in_account_currency.filter(|v| v.is_finite());
        match self.moeda_estrangeira(conta) {
            Some(_) => convertido,
            None => convertido.or(self.amount.filter(|v| v.is_finite())),
        }
    }
}

/// A transação está noutra moeda e a fonte ainda não a converteu: fica para a próxima coleta.
#[must_use]
pub fn espera_conversao(bruta: &Value, conta: &Conta) -> bool {
    Transacao::deserialize(bruta)
        .is_ok_and(|t| t.moeda_estrangeira(conta).is_some() && t.valor_na_conta(conta).is_none())
}

/// A transação bruta como registro. `None` sem id, data ou valor na moeda da conta.
#[must_use]
pub fn registro_da_transacao(bruta: &Value, conta: &Conta) -> Option<Registro> {
    let t = Transacao::deserialize(bruta).ok()?;
    let valor = t.valor_na_conta(conta)?;
    let estrangeira = t.moeda_estrangeira(conta).map(str::to_owned);
    let bruto = t.amount.filter(|v| v.is_finite());
    let data = dia(t.date.as_deref())?;
    let ciclo = sbf_inventario::visao_geral::ciclo_da_data(&data)?;
    if t.id.is_empty() {
        return None;
    }
    let entrou = t.tipo.as_deref() == Some("CREDIT");
    // Para a contraparte vale o sinal quando o `type` não vem.
    let saiu = t.tipo.as_deref() == Some("DEBIT") || (t.tipo.is_none() && valor < 0.0);
    let (tipo, data_tipo) = match (conta.cartao(), entrou) {
        (true, true) => ("estorno", "compra"),
        (true, false) => ("compra", "compra"),
        (false, true) => ("credito", "pagamento"),
        (false, false) => ("debito", "pagamento"),
    };
    let pagamento = t.payment_data.unwrap_or_default();
    let outra = if saiu {
        pagamento.receiver
    } else {
        pagamento.payer
    }
    .unwrap_or_default();
    let cartao = t.credit_card_metadata.unwrap_or_default();
    let comerciante = t.merchant.unwrap_or_default();
    let parcela = match (cartao.installment_number, cartao.total_installments) {
        (Some(numero), Some(total)) if total > 1 && numero > 0 => {
            // O total da compra vem na moeda dela: em moeda estrangeira, não se escreve.
            let compra = cartao
                .total_amount
                .filter(|v| v.is_finite() && estrangeira.is_none())
                .map(centavos)
                .map(|c| format!(" de {}.{:02}", c / 100, c % 100))
                .unwrap_or_default();
            Some(Parcela {
                numero,
                total,
                descricao: format!("parcela {numero}/{total}{compra}"),
                valor_centavos: -centavos(valor),
            })
        }
        _ => None,
    };
    let com_sinal = |v: f64| if entrou { centavos(v) } else { -centavos(v) };
    let original = estrangeira.zip(bruto).and_then(|(moeda, b)| {
        (com_sinal(b) != com_sinal(valor)).then(|| Original {
            moeda,
            valor_centavos: com_sinal(b),
        })
    });
    Some(Registro {
        external_ref: format!("pluggy:txn_{}", t.id),
        tipo,
        data_tipo,
        ciclo,
        valor_centavos: com_sinal(valor),
        original,
        descricao: t
            .description
            .filter(|d| !d.is_empty())
            .or(t.description_raw.filter(|d| !d.is_empty())),
        fornecedor: comerciante.business_name.or(comerciante.name),
        categoria: t.category,
        conta: conta.nome_de_exibicao(),
        contraparte: limpo(outra.name.as_deref()),
        contraparte_doc: limpo(outra.document_number.and_then(|d| d.value).as_deref()),
        data_compra: dia(cartao.purchase_date.as_deref()),
        merchant_cnpj: limpo(comerciante.cnpj.as_deref()),
        fatura_ref: limpo(cartao.bill_id.as_deref()),
        parcela,
        data,
    })
}

/// Uma fatura de cartão como registro de saída no vencimento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fatura {
    pub external_ref: String,
    pub data: String,
    pub ciclo: String,
    pub valor_centavos: i64,
    pub descricao: String,
    pub conta: String,
}

/// A fatura de `/bills`. `None` sem id, vencimento ou total. A conta é o nome cru da Pluggy,
/// como o script gravava.
#[must_use]
pub fn fatura(bruta: &Value, conta: &Conta) -> Option<Fatura> {
    let id = bruta["id"].as_str()?;
    let data = dia(bruta["dueDate"].as_str())?;
    let total = bruta["totalAmount"].as_f64()?;
    let minimo = bruta["minimumPaymentAmount"]
        .as_f64()
        .map(centavos)
        .map(|c| format!(" (mínimo {}.{:02})", c / 100, c % 100))
        .unwrap_or_default();
    Some(Fatura {
        external_ref: format!("pluggy:bill_{id}"),
        ciclo: sbf_inventario::visao_geral::ciclo_da_data(&data)?,
        data,
        valor_centavos: -centavos(total),
        descricao: format!("Fatura do cartão{minimo}"),
        conta: conta.name.clone().unwrap_or_default(),
    })
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    fn banco() -> Conta {
        Conta {
            id: "c1".into(),
            name: Some("BANCO EXEMPLO   ".into()),
            tipo: "BANK".into(),
            number: Some("0001-2".into()),
            ..Conta::default()
        }
    }

    fn cartao() -> Conta {
        Conta {
            tipo: "CREDIT".into(),
            number: None,
            ..banco()
        }
    }

    #[test]
    fn moeda_estrangeira_vale_o_convertido_e_sem_conversao_fica_de_fora() {
        let compra = |extra: Value| {
            let mut t = json!({"id": "i", "type": "DEBIT", "amount": 10, "date": "2026-03-10",
                "currencyCode": "USD",
                "creditCardMetadata": {"installmentNumber": 1, "totalInstallments": 2,
                    "totalAmount": 20}});
            t.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            t
        };
        let com = compra(json!({"amountInAccountCurrency": 54.3}));
        let r = registro_da_transacao(&com, &cartao()).unwrap();
        assert_eq!(r.valor_centavos, -5_430);
        assert_eq!(
            r.original,
            Some(Original {
                moeda: "USD".into(),
                valor_centavos: -1_000
            })
        );
        let p = r.parcela.unwrap();
        assert_eq!(
            (p.valor_centavos, p.descricao.as_str()),
            (-5_430, "parcela 1/2")
        );
        assert!(!espera_conversao(&com, &cartao()));

        let sem = compra(json!({}));
        assert!(registro_da_transacao(&sem, &cartao()).is_none());
        assert!(espera_conversao(&sem, &cartao()));
        // Numa conta na mesma moeda, `amount` já vale.
        let dolar = Conta {
            currency_code: Some("USD".into()),
            ..cartao()
        };
        let r = registro_da_transacao(&sem, &dolar).unwrap();
        assert_eq!((r.valor_centavos, r.original), (-1_000, None));
    }

    #[test]
    fn nome_de_exibicao_distingue_poupanca_e_numero() {
        assert_eq!(banco().nome_de_exibicao(), "BANCO EXEMPLO · 0001-2");
        let p = Conta {
            subtype: Some("SAVINGS_ACCOUNT".into()),
            ..banco()
        };
        assert_eq!(p.nome_de_exibicao(), "BANCO EXEMPLO Poupança · 0001-2");
        assert_eq!(Conta::default().nome_de_exibicao(), "Conta");
    }

    #[test]
    fn pix_enviado_sai_com_quem_recebeu() {
        let r = registro_da_transacao(
            &json!({
                "id": "t1", "type": "DEBIT", "amount": -150, "date": "2026-03-10T03:00:00Z",
                "description": "PIX ENVIADO", "category": "Transfer - PIX",
                "paymentData": {
                    "payer": {"name": "Titular"},
                    "receiver": {"name": "  Maria  Ficticia ",
                                 "documentNumber": {"value": "***.111.222-**"}}
                }
            }),
            &banco(),
        )
        .expect("registro");
        assert_eq!(r.external_ref, "pluggy:txn_t1");
        assert_eq!((r.tipo, r.data_tipo), ("debito", "pagamento"));
        assert_eq!(
            (r.data.as_str(), r.ciclo.as_str()),
            ("2026-03-10", "2026-02")
        );
        assert_eq!(r.valor_centavos, -15_000);
        assert_eq!(r.contraparte.as_deref(), Some("Maria Ficticia"));
        assert_eq!(r.contraparte_doc.as_deref(), Some("***.111.222-**"));
        assert_eq!(r.categoria.as_deref(), Some("Transfer - PIX"));
        assert_eq!(r.parcela, None);
    }

    #[test]
    fn no_cartao_o_type_manda_no_sinal_e_a_parcela_vem_com_o_total() {
        let r = registro_da_transacao(
            &json!({
                "id": "t3", "type": "DEBIT", "amount": 38.99, "date": "2026-07-20",
                "description": "", "descriptionRaw": "LOJA EXEMPLO 3/10",
                "creditCardMetadata": {"installmentNumber": 3, "totalInstallments": 10,
                    "totalAmount": 389.9, "purchaseDate": "2026-05-05T00:00:00Z", "billId": "b9"},
                "merchant": {"name": "Loja", "businessName": "Loja Exemplo LTDA",
                             "cnpj": "11222333000144"}
            }),
            &cartao(),
        )
        .expect("registro");
        assert_eq!(
            (r.tipo, r.data_tipo, r.valor_centavos),
            ("compra", "compra", -3_899)
        );
        assert_eq!(r.ciclo, "2026-07");
        assert_eq!(r.descricao.as_deref(), Some("LOJA EXEMPLO 3/10"));
        assert_eq!(r.fornecedor.as_deref(), Some("Loja Exemplo LTDA"));
        assert_eq!(r.data_compra.as_deref(), Some("2026-05-05"));
        assert_eq!(r.fatura_ref.as_deref(), Some("b9"));
        let p = r.parcela.expect("parcela");
        assert_eq!((p.numero, p.total, p.valor_centavos), (3, 10, -3_899));
        assert_eq!(p.descricao, "parcela 3/10 de 389.90");

        let estorno = registro_da_transacao(
            &json!({"id": "t4", "type": "CREDIT", "amount": -10, "date": "2026-07-19",
                    "creditCardMetadata": {"installmentNumber": 1, "totalInstallments": 1}}),
            &cartao(),
        )
        .expect("estorno");
        assert_eq!((estorno.tipo, estorno.valor_centavos), ("estorno", 1_000));
        assert_eq!((estorno.parcela, estorno.ciclo.as_str()), (None, "2026-06"));
    }

    #[test]
    fn sem_data_ou_valor_nao_vira_registro() {
        for t in [
            json!({"id": "a", "amount": 1}),
            json!({"id": "a", "date": "10/03/2026", "amount": 1}),
            json!({"id": "a", "date": "2026-03-10"}),
            json!({"date": "2026-03-10", "amount": 1}),
        ] {
            assert_eq!(registro_da_transacao(&t, &banco()), None, "{t}");
        }
    }

    #[test]
    fn fatura_vira_saida_no_vencimento() {
        let f = fatura(
            &json!({"id": "b1", "dueDate": "2026-11-10T00:00:00Z", "totalAmount": 1715,
                    "minimumPaymentAmount": 257.25}),
            &cartao(),
        )
        .expect("fatura");
        assert_eq!(f.external_ref, "pluggy:bill_b1");
        assert_eq!(
            (f.data.as_str(), f.ciclo.as_str()),
            ("2026-11-10", "2026-10")
        );
        assert_eq!(f.valor_centavos, -171_500);
        assert_eq!(f.descricao, "Fatura do cartão (mínimo 257.25)");
        assert_eq!(f.conta, "BANCO EXEMPLO   ");
        assert_eq!(
            fatura(&json!({"id": "b2", "totalAmount": 10}), &cartao()),
            None
        );
    }
}
