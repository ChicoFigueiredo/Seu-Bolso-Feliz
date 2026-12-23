//! A API da Pluggy vista pela coleta: só `GET`. O cliente real autentica por
//! `clientId`/`clientSecret` e guarda a `apiKey`; os testes usam uma falsa.

use std::cell::RefCell;
use std::time::Duration;

use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::credenciais::Credenciais;
use crate::{Erro, Resultado};

/// O endereço da API.
pub const BASE: &str = "https://api.pluggy.ai";

/// Leitura da Pluggy.
pub trait Api {
    /// `GET caminho?parametros`, o corpo em JSON.
    ///
    /// # Errors
    /// Rede, credencial recusada ou resposta de erro.
    fn pegar(&self, caminho: &str, parametros: &[(&str, &str)]) -> Resultado<Value>;
}

/// O cliente HTTP. Tem o seu runtime: não chame de dentro de outro.
pub struct ApiHttp {
    rt: tokio::runtime::Runtime,
    http: reqwest::Client,
    base: String,
    credenciais: Credenciais,
    chave: RefCell<Option<Zeroizing<String>>>,
}

impl std::fmt::Debug for ApiHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiHttp").finish_non_exhaustive()
    }
}

/// Só o recurso (`/items`), sem o id nem a query.
fn recurso(caminho: &str) -> String {
    let nome = caminho.trim_start_matches('/').split(['/', '?']).next();
    format!("/{}", nome.unwrap_or_default())
}

/// O erro de transporte sem a URL (que leva ids).
fn de_transporte(e: reqwest::Error) -> Erro {
    Erro::Rede(e.without_url().to_string())
}

impl ApiHttp {
    /// # Errors
    /// Runtime ou cliente HTTP que não sobe.
    pub fn nova(base: &str, credenciais: Credenciais) -> Resultado<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(de_transporte)?;
        Ok(Self {
            rt,
            http,
            base: base.trim_end_matches('/').to_owned(),
            credenciais,
            chave: RefCell::new(None),
        })
    }

    async fn autenticar(&self) -> Resultado<Zeroizing<String>> {
        let r = self
            .http
            .post(format!("{}/auth", self.base))
            .json(&json!({
                "clientId": self.credenciais.client_id.as_str(),
                "clientSecret": self.credenciais.client_secret.as_str(),
            }))
            .send()
            .await
            .map_err(de_transporte)?;
        let status = r.status().as_u16();
        if matches!(status, 400 | 401 | 403) {
            return Err(Erro::Autorizacao);
        }
        if status >= 300 {
            return Err(Erro::Api {
                status,
                caminho: "/auth".to_owned(),
            });
        }
        let corpo: Value = r.json().await.map_err(de_transporte)?;
        corpo["apiKey"]
            .as_str()
            .map(|c| Zeroizing::new(c.to_owned()))
            .ok_or_else(|| Erro::Resposta("/auth".to_owned()))
    }

    async fn pedir(&self, caminho: &str, parametros: &[(&str, &str)]) -> Resultado<Value> {
        for tentativa in 0..2 {
            let guardada = self.chave.borrow().clone();
            let chave = match guardada {
                Some(c) => c,
                None => {
                    let c = self.autenticar().await?;
                    *self.chave.borrow_mut() = Some(c.clone());
                    c
                }
            };
            let r = self
                .http
                .get(format!("{}{caminho}", self.base))
                .query(parametros)
                .header("X-API-KEY", chave.as_str())
                .send()
                .await
                .map_err(de_transporte)?;
            let status = r.status().as_u16();
            // A chave vale 2 h: uma coleta longa pode precisar de outra.
            if status == 401 && tentativa == 0 {
                *self.chave.borrow_mut() = None;
                continue;
            }
            if status >= 300 {
                return Err(Erro::Api {
                    status,
                    caminho: recurso(caminho),
                });
            }
            return r.json().await.map_err(|_| Erro::Resposta(recurso(caminho)));
        }
        Err(Erro::Autorizacao)
    }
}

impl Api for ApiHttp {
    fn pegar(&self, caminho: &str, parametros: &[(&str, &str)]) -> Resultado<Value> {
        self.rt.block_on(self.pedir(caminho, parametros))
    }
}

/// O `next` da `/v2/transactions` vem como uma query string pronta: o cursor é só o `after`
/// (mandar a query inteira de volta dá 400).
#[must_use]
pub fn extrair_cursor(proximo: Option<&str>) -> Option<String> {
    let p = proximo.filter(|p| !p.is_empty())?;
    if !(p.starts_with('?') || p.starts_with("after=") || p.contains("&after=")) {
        return Some(p.to_owned());
    }
    p.trim_start_matches('?').split('&').find_map(|par| {
        let (k, v) = par.split_once('=')?;
        (k == "after").then(|| decodificar(v))
    })
}

fn decodificar(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut saida = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let par = (b[i] == b'%')
            .then(|| texto.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match par {
            Some(x) => {
                saida.push(x);
                i += 3;
            }
            None => {
                saida.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&saida).into_owned()
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::io::{Read as _, Write as _};

    #[test]
    fn cursor_de_query_string_vira_so_o_after() {
        assert_eq!(
            extrair_cursor(Some("?accountId=c1&after=AbC%3D%3D")).as_deref(),
            Some("AbC==")
        );
        assert_eq!(extrair_cursor(Some("tok")).as_deref(), Some("tok"));
        assert_eq!(extrair_cursor(Some("?accountId=c1")), None);
        assert_eq!(extrair_cursor(None), None);
    }

    /// Um servidor HTTP de mentira que responde as `respostas` em ordem, uma por conexão.
    fn servidor(
        respostas: Vec<(u16, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let ouvido = std::net::TcpListener::bind("127.0.0.1:0").expect("porta");
        let base = format!("http://{}", ouvido.local_addr().expect("endereço"));
        let fio = std::thread::spawn(move || {
            respostas
                .into_iter()
                .map(|(status, corpo)| {
                    let (mut c, _) = ouvido.accept().expect("conexão");
                    let mut lido = [0_u8; 4096];
                    let n = c.read(&mut lido).expect("pedido");
                    let r = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{corpo}",
                        corpo.len()
                    );
                    c.write_all(r.as_bytes()).expect("resposta");
                    String::from_utf8_lossy(&lido[..n]).into_owned()
                })
                .collect()
        });
        (base, fio)
    }

    fn credenciais() -> Credenciais {
        Credenciais::novas("id-ficticio", "segredo-ficticio")
    }

    #[test]
    fn autentica_renova_a_chave_vencida_e_o_erro_nao_leva_id() {
        let (base, fio) = servidor(vec![
            (200, r#"{"apiKey":"chave-um"}"#),
            (401, "{}"),
            (200, r#"{"apiKey":"chave-dois"}"#),
            (200, r#"{"results":[]}"#),
            (404, "{}"),
        ]);
        let api = ApiHttp::nova(&base, credenciais()).expect("api");
        let r = api
            .pegar("/accounts", &[("itemId", "item-ficticio")])
            .expect("contas");
        assert_eq!(r["results"], serde_json::json!([]));
        let e = api.pegar("/items/item-ficticio", &[]).expect_err("404");
        assert_eq!(e.to_string(), "a Pluggy respondeu 404 em /items");
        let pedidos = fio.join().expect("servidor");
        assert!(pedidos[3].to_lowercase().contains("x-api-key: chave-dois"));
    }

    #[test]
    fn credencial_recusada_e_autorizacao() {
        let (base, fio) = servidor(vec![(401, "{}")]);
        let api = ApiHttp::nova(&base, credenciais()).expect("api");
        assert!(matches!(
            api.pegar("/accounts", &[]),
            Err(Erro::Autorizacao)
        ));
        fio.join().expect("servidor");
    }
}
