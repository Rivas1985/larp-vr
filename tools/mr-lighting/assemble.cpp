#include <windows.h>
#include <dxcapi.h>
#include <wrl/client.h>
#include <cstdio>
using Microsoft::WRL::ComPtr;
#define OK(x) if(FAILED(x)){fprintf(stderr,"failed %d\n",__LINE__);return 2;}
bool success(IDxcOperationResult* op){
 HRESULT status;
 if(FAILED(op->GetStatus(&status))||FAILED(status)){
  ComPtr<IDxcBlobEncoding> e; op->GetErrorBuffer(&e);
  if(e) fwrite(e->GetBufferPointer(),1,e->GetBufferSize(),stderr);
  return false;
 }
 return true;
}
int wmain(int argc,wchar_t**argv){
 if(argc!=3)return 1;
 ComPtr<IDxcUtils> u; ComPtr<IDxcAssembler> a; ComPtr<IDxcValidator> v;
 OK(DxcCreateInstance(CLSID_DxcUtils,IID_PPV_ARGS(&u)));
 OK(DxcCreateInstance(CLSID_DxcAssembler,IID_PPV_ARGS(&a)));
 OK(DxcCreateInstance(CLSID_DxcValidator,IID_PPV_ARGS(&v)));
 ComPtr<IDxcBlobEncoding> src; UINT32 cp=DXC_CP_UTF8;
 OK(u->LoadFile(argv[1],&cp,&src));
 ComPtr<IDxcOperationResult> r; OK(a->AssembleToContainer(src.Get(),&r));if(!success(r.Get()))return 3;
 ComPtr<IDxcBlob> b;OK(r->GetResult(&b));r.Reset();
 OK(v->Validate(b.Get(),DxcValidatorFlags_InPlaceEdit,&r));if(!success(r.Get()))return 4;
 FILE* f=_wfopen(argv[2],L"wb");if(!f)return 5;
 auto n=fwrite(b->GetBufferPointer(),1,b->GetBufferSize(),f);fclose(f);
 return n==b->GetBufferSize()?0:6;
}
